//! Bounded exponential backoff for transient replication source errors on a fresh startup.
//!
//! When an index has no sealed tip, a transient transport error during the initial source
//! connection or manifest fetch is retried under [`StartupRetry`] while observing a shutdown
//! signal. Non-retryable [`FetchError`]s fail immediately without sleeping.

use std::{pin::pin, time::Duration};

use tracing::warn;

use crate::fetch::{ErrorChain, FetchError};

/// Bounded exponential backoff for transient source failures on a fresh startup.
///
/// The default retries up to [`Self::DEFAULT_MAX_RETRIES`] (5) times with waits starting at
/// [`Self::DEFAULT_INITIAL_WAIT`] (500 ms) and doubling up to [`Self::DEFAULT_MAX_WAIT`] (8 s),
/// for a maximum backoff of 15.5 s (`0.5 + 1 + 2 + 4 + 8`) across 6 total attempts. That is long
/// enough to ride out a peer restart, DNS hiccup, or brief network blip during startup, while
/// still failing promptly on a bad `--replicate-from` target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StartupRetry {
    /// Maximum number of retries after the initial attempt fails. `0` disables retries.
    pub max_retries: u32,
    /// Wait before the first retry.
    pub initial_wait: Duration,
    /// Upper bound on the wait before any single retry.
    pub max_wait: Duration,
}

impl StartupRetry {
    /// Default maximum number of retries after the first failed attempt.
    pub const DEFAULT_MAX_RETRIES: u32 = 5;
    /// Default wait before the first retry.
    pub const DEFAULT_INITIAL_WAIT: Duration = Duration::from_millis(500);
    /// Default cap on a single backoff wait.
    pub const DEFAULT_MAX_WAIT: Duration = Duration::from_secs(8);
    /// A policy that performs no retries.
    pub const NONE: Self =
        Self { max_retries: 0, initial_wait: Duration::ZERO, max_wait: Duration::ZERO };

    /// The wait before `retry` (0-indexed: `0` is the wait after the first failed attempt), or
    /// `None` once [`Self::max_retries`] retries have been attempted.
    pub fn wait_for(&self, retry: u32) -> Option<Duration> {
        if retry >= self.max_retries {
            return None;
        }
        let factor = 1_u32.checked_shl(retry).unwrap_or(u32::MAX);
        Some(self.initial_wait.saturating_mul(factor).min(self.max_wait))
    }

    /// Runs `operation`, retrying [`FetchError::is_retryable`] errors under this policy until it
    /// succeeds, fails with a non-retryable error, exhausts [`Self::max_retries`], or `shutdown`
    /// resolves.
    ///
    /// Returns `Ok(None)` when `shutdown` resolves before `operation` finishes.
    pub async fn run<T, Op, Fut, Cancel>(
        self,
        operation_name: &str,
        shutdown: Cancel,
        mut operation: Op,
    ) -> Result<Option<T>, FetchError>
    where
        Op: FnMut() -> Fut,
        Fut: Future<Output = Result<T, FetchError>>,
        Cancel: Future<Output = ()>,
    {
        let mut shutdown = pin!(shutdown);
        let mut retries = 0_u32;
        loop {
            let result = tokio::select! {
                biased;
                () = &mut shutdown => return Ok(None),
                result = operation() => result,
            };
            let error = match result {
                Ok(value) => return Ok(Some(value)),
                Err(error) => error,
            };
            let wait = if error.is_retryable() { self.wait_for(retries) } else { None };
            let Some(wait) = wait else {
                return Err(error);
            };
            retries += 1;
            warn!(
                operation = operation_name,
                error = %ErrorChain(&error),
                retry = retries,
                max_retries = self.max_retries,
                ?wait,
                "transient replication source error; retrying"
            );
            drop(error);
            tokio::select! {
                biased;
                () = &mut shutdown => return Ok(None),
                () = tokio::time::sleep(wait) => {}
            }
        }
    }
}

impl Default for StartupRetry {
    fn default() -> Self {
        Self {
            max_retries: Self::DEFAULT_MAX_RETRIES,
            initial_wait: Self::DEFAULT_INITIAL_WAIT,
            max_wait: Self::DEFAULT_MAX_WAIT,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    use tokio::{sync::Notify, time::Instant};
    use tonic::Status;

    use super::*;

    #[test]
    fn backoff_doubles_caps_and_stops_at_max_retries() {
        let policy = StartupRetry::default();
        let waits: Vec<_> = (0..=policy.max_retries).map(|retry| policy.wait_for(retry)).collect();
        let ms = |millis| Some(Duration::from_millis(millis));
        assert_eq!(waits, [ms(500), ms(1_000), ms(2_000), ms(4_000), ms(8_000), None]);

        let capped = StartupRetry {
            max_retries: 4,
            initial_wait: Duration::from_secs(2),
            max_wait: Duration::from_secs(5),
        };
        let sec = |secs| Some(Duration::from_secs(secs));
        let waits: Vec<_> = (0..=4).map(|retry| capped.wait_for(retry)).collect();
        assert_eq!(waits, [sec(2), sec(4), sec(5), sec(5), None]);
        assert_eq!(StartupRetry::NONE.wait_for(0), None);
    }

    #[tokio::test(start_paused = true)]
    async fn transient_failure_retries_then_succeeds() {
        let attempts = Arc::new(AtomicU32::new(0));
        let start = Instant::now();
        let result = StartupRetry::default()
            .run("connect", std::future::pending(), || {
                let attempts = Arc::clone(&attempts);
                async move {
                    let attempt = attempts.fetch_add(1, Ordering::Relaxed);
                    if attempt < 2 {
                        return Err(FetchError::Grpc(Status::unavailable("starting")));
                    }
                    Ok(attempt)
                }
            })
            .await
            .unwrap();

        assert_eq!(result, Some(2));
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
        // Two retries wait 500 ms + 1 s = 1.5 s.
        assert_eq!(start.elapsed(), Duration::from_millis(1_500));
    }

    #[tokio::test(start_paused = true)]
    async fn persistent_retryable_failure_stops_after_max_retries() {
        let attempts = Arc::new(AtomicU32::new(0));
        let start = Instant::now();
        let error = StartupRetry::default()
            .run("manifest", std::future::pending(), || {
                let attempts = Arc::clone(&attempts);
                async move {
                    attempts.fetch_add(1, Ordering::Relaxed);
                    Err::<(), _>(FetchError::Grpc(Status::unavailable("down")))
                }
            })
            .await
            .unwrap_err();

        assert!(
            matches!(error, FetchError::Grpc(status) if status.code() == tonic::Code::Unavailable)
        );
        assert_eq!(attempts.load(Ordering::Relaxed), StartupRetry::DEFAULT_MAX_RETRIES + 1);
        // 0.5 + 1 + 2 + 4 + 8 = 15.5 s.
        assert_eq!(start.elapsed(), Duration::from_millis(15_500));
    }

    #[tokio::test(start_paused = true)]
    async fn terminal_and_stalled_errors_do_not_retry() {
        for make_error in [
            || FetchError::Signature { path: "manifest.json".to_owned() },
            || FetchError::Grpc(Status::unimplemented("not a replicator")),
            || FetchError::Stalled,
        ] {
            let attempts = Arc::new(AtomicU32::new(0));
            let start = Instant::now();
            let result = StartupRetry::default()
                .run("manifest", std::future::pending(), || {
                    let attempts = Arc::clone(&attempts);
                    let error = make_error();
                    async move {
                        attempts.fetch_add(1, Ordering::Relaxed);
                        Err::<(), _>(error)
                    }
                })
                .await;

            assert!(result.is_err());
            assert_eq!(attempts.load(Ordering::Relaxed), 1);
            assert_eq!(start.elapsed(), Duration::ZERO);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_during_backoff_returns_promptly() {
        let shutdown = Arc::new(Notify::new());
        let first_failed = Arc::new(Notify::new());
        let attempts = Arc::new(AtomicU32::new(0));
        let start = Instant::now();

        let trigger = {
            let shutdown = Arc::clone(&shutdown);
            let first_failed = Arc::clone(&first_failed);
            tokio::spawn(async move {
                first_failed.notified().await;
                // Advance 100 ms into the 1 s backoff, then trigger shutdown.
                tokio::time::sleep(Duration::from_millis(100)).await;
                shutdown.notify_one();
            })
        };

        let result = StartupRetry::default()
            .run("connect", shutdown.notified(), || {
                let attempts = Arc::clone(&attempts);
                let first_failed = Arc::clone(&first_failed);
                async move {
                    attempts.fetch_add(1, Ordering::Relaxed);
                    first_failed.notify_one();
                    Err::<(), _>(FetchError::Grpc(Status::unavailable("down")))
                }
            })
            .await
            .unwrap();

        trigger.await.unwrap();
        assert_eq!(result, None);
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        assert_eq!(start.elapsed(), Duration::from_millis(100));
    }
}
