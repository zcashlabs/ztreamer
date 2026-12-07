//! Server-wide admission control for [`CompactService`](super::CompactService) work classes.
//!
//! Each work class bounds how many requests of that kind run at a time across all connections and
//! clones of a service. A request waits up to [`WORK_ADMISSION_TIMEOUT`] for a slot in its class,
//! then fails with `UNAVAILABLE`.

use std::{num::NonZeroUsize, sync::Arc, time::Duration};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tonic::Status;
use tracing::{Instrument as _, Span, field::Empty};

use crate::metrics::WorkLimitMetrics;

/// The default number of block-range streams (`GetBlockRange` and `GetBlockRangeNullifiers`) that
/// run at a time. Streams hold a slot across chunk reads and transport backpressure; 16 bounds
/// concurrent LMDB scans and optional per-block transparent fetches. `lightwalletd` defaults
/// `--max-concurrent-blockrange` to 200.
pub const DEFAULT_MAX_CONCURRENT_RANGES: NonZeroUsize = NonZeroUsize::new(16).unwrap();

/// The default number of mempool requests (`GetMempoolStream` and `GetMempoolTx`) that run at a
/// time. Mempool streams stay open until the next block while compact mempool queries fetch and
/// convert the current mempool snapshot; 32 leaves headroom for active wallets while capping
/// concurrent producer tasks and backend mempool reads.
pub const DEFAULT_MAX_CONCURRENT_MEMPOOL: NonZeroUsize = NonZeroUsize::new(32).unwrap();

/// The default number of transparent-address requests (history, UTXOs, and balances) that run at a
/// time. These queries hit the node's transparent address index and can hold a streaming producer
/// or materialize large UTXO/txid responses; 32 allows parallel wallet checks without saturating
/// backend address-index capacity.
pub const DEFAULT_MAX_CONCURRENT_ADDRESS: NonZeroUsize = NonZeroUsize::new(32).unwrap();

/// The default number of uncached tree-state and subtree-root requests that run at a time. Cache
/// and index hits bypass this limit; misses perform remote RPCs, blocking frontier decodes, or
/// LMDB hash resolution, so 16 tightly bounds miss amplification.
pub const DEFAULT_MAX_CONCURRENT_TREE_STATE: NonZeroUsize = NonZeroUsize::new(16).unwrap();

/// The default number of unary block lookups (`GetBlock` and `GetBlockNullifiers`) that run at a
/// time. Single-block lookups are short-lived compared to range streams, so 64 avoids throttling
/// normal bursts while bounding blocking-pool reads and above-tip node fetches.
pub const DEFAULT_MAX_CONCURRENT_UNARY_BLOCK: NonZeroUsize = NonZeroUsize::new(64).unwrap();

/// The default number of `SendTransaction` requests that run at a time. Each submission carries up
/// to 2 MB, deserializes the transaction, and invokes node validation; 16 bounds in-flight payload
/// memory and submission pressure.
pub const DEFAULT_MAX_CONCURRENT_SEND_TRANSACTION: NonZeroUsize = NonZeroUsize::new(16).unwrap();

/// How long a request waits for a slot in its work class before it fails with `UNAVAILABLE`, as in
/// `lightwalletd`. The deadline or the cancel of the client ends the wait sooner: tonic drops the
/// future of the request.
pub const WORK_ADMISSION_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a block-range request waits for a slot before it fails with `UNAVAILABLE`. Equal to
/// [`WORK_ADMISSION_TIMEOUT`].
pub const RANGE_ADMISSION_TIMEOUT: Duration = WORK_ADMISSION_TIMEOUT;

/// The slots of one work class, shared by the clones of a service. With no limit, each request
/// runs at once.
#[derive(Clone, Debug)]
pub(crate) struct WorkLimit {
    class: WorkClass,
    slots: Option<Slots>,
    metrics: WorkLimitMetrics,
}

impl WorkLimit {
    /// At most `limit` concurrent requests of `class`, or no limit for `None`.
    pub(crate) fn new(class: WorkClass, limit: Option<NonZeroUsize>) -> Self {
        let slots =
            limit.map(|limit| Slots { semaphore: Arc::new(Semaphore::new(limit.get())), limit });
        let metrics = WorkLimitMetrics::new(class.label());
        Self { class, slots, metrics }
    }

    /// Waits up to [`WORK_ADMISSION_TIMEOUT`] for a slot. The caller holds the permit until its
    /// work ends or its response stream is dropped. Returns `Ok(None)` when there is no limit.
    pub(crate) async fn admit(&self) -> Result<Option<OwnedSemaphorePermit>, Status> {
        let Some(slots) = &self.slots else {
            return Ok(None);
        };
        match Arc::clone(&slots.semaphore).try_acquire_owned() {
            Ok(permit) => return Ok(Some(permit)),
            Err(TryAcquireError::Closed) => return Err(self.reject_closed()),
            Err(TryAcquireError::NoPermits) => {}
        }

        let span = tracing::debug_span!(
            "work.admit",
            work_class = self.class.label(),
            limit = slots.limit.get(),
            otel.status_code = Empty,
            otel.status_description = Empty,
        );
        async {
            match tokio::time::timeout(
                WORK_ADMISSION_TIMEOUT,
                Arc::clone(&slots.semaphore).acquire_owned(),
            )
            .await
            {
                Ok(Ok(permit)) => Ok(Some(permit)),
                Ok(Err(_)) => {
                    Span::current().record("otel.status_code", "ERROR");
                    Span::current().record("otel.status_description", "work pool is closed");
                    Err(self.reject_closed())
                }
                Err(_) => {
                    Span::current().record("otel.status_code", "ERROR");
                    Span::current().record("otel.status_description", "admission timeout");
                    self.metrics.rejected();
                    tracing::warn!(
                        work_class = self.class.label(),
                        limit = slots.limit.get(),
                        "work admission timed out; rejecting request"
                    );
                    Err(Status::unavailable(format!(
                        "too many concurrent {} requests; retry shortly",
                        self.class.name()
                    )))
                }
            }
        }
        .instrument(span)
        .await
    }

    fn reject_closed(&self) -> Status {
        self.metrics.rejected();
        tracing::warn!(work_class = self.class.label(), "work admission pool is closed");
        Status::unavailable(format!("{} request pool is closed", self.class.name()))
    }
}

/// The shared semaphore and configured concurrency bound of one [`WorkLimit`].
#[derive(Clone, Debug)]
struct Slots {
    semaphore: Arc<Semaphore>,
    limit: NonZeroUsize,
}

/// The work classes of [`CompactService`](super::CompactService) guarded by [`WorkLimit`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WorkClass {
    /// `GetBlockRange` and `GetBlockRangeNullifiers` streams.
    Ranges,
    /// `GetMempoolStream` and `GetMempoolTx` requests.
    Mempool,
    /// Transparent-address history, UTXO, and balance requests.
    Address,
    /// Uncached `GetTreeState`, `GetLatestTreeState`, and `GetSubtreeRoots` work.
    TreeState,
    /// `GetBlock` and `GetBlockNullifiers` unary lookups.
    UnaryBlock,
    /// `SendTransaction` submissions.
    SendTransaction,
}

impl WorkClass {
    /// Human-readable class name used in `UNAVAILABLE` status messages.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Ranges => "block-range",
            Self::Mempool => "mempool",
            Self::Address => "address",
            Self::TreeState => "tree-state",
            Self::UnaryBlock => "unary-block",
            Self::SendTransaction => "send-transaction",
        }
    }

    /// Stable snake-case label used in tracing fields and Prometheus metrics.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Ranges => "block_range",
            Self::Mempool => "mempool",
            Self::Address => "address",
            Self::TreeState => "tree_state",
            Self::UnaryBlock => "unary_block",
            Self::SendTransaction => "send_transaction",
        }
    }
}

/// Server-wide concurrency limits for the work classes of
/// [`CompactService`](super::CompactService).
///
/// Each class bounds the requests of that kind that run at a time across all connections and
/// clones of a service. `None` sets no limit for a class. Start from [`Self::default`] and
/// override individual classes with the `with_*` builders.
///
/// ```
/// use std::num::NonZeroUsize;
/// use ztreamer_service::WorkLimits;
///
/// let limits = WorkLimits::default()
///     .with_ranges(NonZeroUsize::new(8))
///     .with_mempool(None);
/// assert_eq!(limits.ranges(), NonZeroUsize::new(8));
/// assert_eq!(limits.mempool(), None);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkLimits {
    ranges: Option<NonZeroUsize>,
    mempool: Option<NonZeroUsize>,
    address: Option<NonZeroUsize>,
    tree_state: Option<NonZeroUsize>,
    unary_block: Option<NonZeroUsize>,
    send_transaction: Option<NonZeroUsize>,
}

impl WorkLimits {
    /// Default limit for [`Self::ranges`].
    pub const DEFAULT_RANGES: NonZeroUsize = DEFAULT_MAX_CONCURRENT_RANGES;
    /// Default limit for [`Self::mempool`].
    pub const DEFAULT_MEMPOOL: NonZeroUsize = DEFAULT_MAX_CONCURRENT_MEMPOOL;
    /// Default limit for [`Self::address`].
    pub const DEFAULT_ADDRESS: NonZeroUsize = DEFAULT_MAX_CONCURRENT_ADDRESS;
    /// Default limit for [`Self::tree_state`].
    pub const DEFAULT_TREE_STATE: NonZeroUsize = DEFAULT_MAX_CONCURRENT_TREE_STATE;
    /// Default limit for [`Self::unary_block`].
    pub const DEFAULT_UNARY_BLOCK: NonZeroUsize = DEFAULT_MAX_CONCURRENT_UNARY_BLOCK;
    /// Default limit for [`Self::send_transaction`].
    pub const DEFAULT_SEND_TRANSACTION: NonZeroUsize = DEFAULT_MAX_CONCURRENT_SEND_TRANSACTION;

    /// Sets the maximum concurrent block-range streams. `None` sets no limit.
    #[must_use]
    pub const fn with_ranges(mut self, limit: Option<NonZeroUsize>) -> Self {
        self.ranges = limit;
        self
    }

    /// Sets the maximum concurrent mempool requests and streams. `None` sets no limit.
    #[must_use]
    pub const fn with_mempool(mut self, limit: Option<NonZeroUsize>) -> Self {
        self.mempool = limit;
        self
    }

    /// Sets the maximum concurrent transparent-address requests. `None` sets no limit.
    #[must_use]
    pub const fn with_address(mut self, limit: Option<NonZeroUsize>) -> Self {
        self.address = limit;
        self
    }

    /// Sets the maximum concurrent uncached tree-state and subtree-root requests. `None` sets no
    /// limit.
    #[must_use]
    pub const fn with_tree_state(mut self, limit: Option<NonZeroUsize>) -> Self {
        self.tree_state = limit;
        self
    }

    /// Sets the maximum concurrent unary block lookups. `None` sets no limit.
    #[must_use]
    pub const fn with_unary_block(mut self, limit: Option<NonZeroUsize>) -> Self {
        self.unary_block = limit;
        self
    }

    /// Sets the maximum concurrent `SendTransaction` requests. `None` sets no limit.
    #[must_use]
    pub const fn with_send_transaction(mut self, limit: Option<NonZeroUsize>) -> Self {
        self.send_transaction = limit;
        self
    }

    /// Returns the block-range concurrency limit, or `None` when unlimited.
    pub const fn ranges(self) -> Option<NonZeroUsize> {
        self.ranges
    }

    /// Returns the mempool concurrency limit, or `None` when unlimited.
    pub const fn mempool(self) -> Option<NonZeroUsize> {
        self.mempool
    }

    /// Returns the transparent-address concurrency limit, or `None` when unlimited.
    pub const fn address(self) -> Option<NonZeroUsize> {
        self.address
    }

    /// Returns the tree-state concurrency limit, or `None` when unlimited.
    pub const fn tree_state(self) -> Option<NonZeroUsize> {
        self.tree_state
    }

    /// Returns the unary-block concurrency limit, or `None` when unlimited.
    pub const fn unary_block(self) -> Option<NonZeroUsize> {
        self.unary_block
    }

    /// Returns the transaction-submission concurrency limit, or `None` when unlimited.
    pub const fn send_transaction(self) -> Option<NonZeroUsize> {
        self.send_transaction
    }
}

impl Default for WorkLimits {
    /// Every work class initialized to its `DEFAULT_*` constant.
    fn default() -> Self {
        Self {
            ranges: Some(Self::DEFAULT_RANGES),
            mempool: Some(Self::DEFAULT_MEMPOOL),
            address: Some(Self::DEFAULT_ADDRESS),
            tree_state: Some(Self::DEFAULT_TREE_STATE),
            unary_block: Some(Self::DEFAULT_UNARY_BLOCK),
            send_transaction: Some(Self::DEFAULT_SEND_TRANSACTION),
        }
    }
}

/// The runtime [`WorkLimit`] pool for every [`WorkClass`] of a
/// [`CompactService`](super::CompactService).
#[derive(Clone, Debug)]
pub(crate) struct WorkLimiters {
    ranges: WorkLimit,
    mempool: WorkLimit,
    address: WorkLimit,
    tree_state: WorkLimit,
    unary_block: WorkLimit,
    send_transaction: WorkLimit,
}

impl WorkLimiters {
    /// Builds one [`WorkLimit`] per work class from `limits`.
    pub(crate) fn new(limits: WorkLimits) -> Self {
        Self {
            ranges: WorkLimit::new(WorkClass::Ranges, limits.ranges),
            mempool: WorkLimit::new(WorkClass::Mempool, limits.mempool),
            address: WorkLimit::new(WorkClass::Address, limits.address),
            tree_state: WorkLimit::new(WorkClass::TreeState, limits.tree_state),
            unary_block: WorkLimit::new(WorkClass::UnaryBlock, limits.unary_block),
            send_transaction: WorkLimit::new(WorkClass::SendTransaction, limits.send_transaction),
        }
    }

    /// Returns the admission limiter for `class`.
    pub(crate) const fn for_class(&self, class: WorkClass) -> &WorkLimit {
        match class {
            WorkClass::Ranges => &self.ranges,
            WorkClass::Mempool => &self.mempool,
            WorkClass::Address => &self.address,
            WorkClass::TreeState => &self.tree_state,
            WorkClass::UnaryBlock => &self.unary_block,
            WorkClass::SendTransaction => &self.send_transaction,
        }
    }

    /// Replaces only the block-range admission limiter.
    pub(crate) fn set_ranges(&mut self, limit: Option<NonZeroUsize>) {
        self.ranges = WorkLimit::new(WorkClass::Ranges, limit);
    }
}

impl Default for WorkLimiters {
    fn default() -> Self {
        Self::new(WorkLimits::default())
    }
}

#[cfg(test)]
mod tests {
    use std::task::Poll;

    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use ztreamer_chain::test_utils::{capture_spans, closed_spans_under};

    use super::*;
    use crate::test_utils::EphemeralService;

    const ALL_CLASSES: [WorkClass; 6] = [
        WorkClass::Ranges,
        WorkClass::Mempool,
        WorkClass::Address,
        WorkClass::TreeState,
        WorkClass::UnaryBlock,
        WorkClass::SendTransaction,
    ];

    #[tokio::test]
    async fn admits_under_limit_and_releases_on_drop() {
        let limiter = WorkLimit::new(WorkClass::Mempool, NonZeroUsize::new(2));
        let clone = limiter.clone();

        let first = limiter.admit().await.unwrap();
        let second = clone.admit().await.unwrap();
        assert!(first.is_some());
        assert!(second.is_some());

        let waiting = clone.admit();
        tokio::pin!(waiting);
        assert!(
            std::future::poll_fn(|cx| {
                Poll::Ready(std::future::Future::poll(waiting.as_mut(), cx).is_pending())
            })
            .await
        );

        drop(first);
        let third = tokio::time::timeout(Duration::from_secs(1), waiting)
            .await
            .expect("dropping a permit frees a slot")
            .unwrap();
        assert!(third.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn full_limit_times_out_with_unavailable_and_names_each_class() {
        for class in ALL_CLASSES {
            let limiter = WorkLimit::new(class, NonZeroUsize::new(1));
            let _held = limiter.admit().await.unwrap().expect("limited class returns a permit");

            let started = tokio::time::Instant::now();
            let error = limiter.admit().await.unwrap_err();
            assert_eq!(started.elapsed(), WORK_ADMISSION_TIMEOUT);
            assert_eq!(error.code(), tonic::Code::Unavailable);
            assert_eq!(
                error.message(),
                format!("too many concurrent {} requests; retry shortly", class.name())
            );
        }
    }

    #[tokio::test]
    async fn unlimited_admits_immediately_without_a_permit() {
        let limiter = WorkLimit::new(WorkClass::UnaryBlock, None);
        for _ in 0..8 {
            assert!(limiter.admit().await.unwrap().is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn service_wires_independent_limits_for_all_work_classes() {
        let limits = WorkLimits::default()
            .with_ranges(NonZeroUsize::new(1))
            .with_mempool(NonZeroUsize::new(2))
            .with_address(NonZeroUsize::new(1))
            .with_tree_state(NonZeroUsize::new(1))
            .with_unary_block(NonZeroUsize::new(2))
            .with_send_transaction(None);
        let ctx = EphemeralService::empty().await;
        let service = ctx.service.with_work_limits(limits);
        let clone = service.clone();

        // Saturating one class shares slots across clones without blocking other classes.
        let _address_held = service.work_limit(WorkClass::Address).admit().await.unwrap();
        let _mempool_a = service.work_limit(WorkClass::Mempool).admit().await.unwrap();
        let _mempool_b = clone.work_limit(WorkClass::Mempool).admit().await.unwrap();
        let _tree_held = service.work_limit(WorkClass::TreeState).admit().await.unwrap();
        let _block_a = service.work_limit(WorkClass::UnaryBlock).admit().await.unwrap();
        let _block_b = clone.work_limit(WorkClass::UnaryBlock).admit().await.unwrap();
        assert!(service.work_limit(WorkClass::SendTransaction).admit().await.unwrap().is_none());

        let error = clone.work_limit(WorkClass::Address).admit().await.unwrap_err();
        assert_eq!(error.code(), tonic::Code::Unavailable);
        assert!(error.message().contains("address"), "{}", error.message());

        let error = clone.work_limit(WorkClass::TreeState).admit().await.unwrap_err();
        assert_eq!(error.code(), tonic::Code::Unavailable);
        assert!(error.message().contains("tree-state"), "{}", error.message());
    }

    #[test]
    fn rejection_records_metric_and_error_span() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let limiter = metrics::with_local_recorder(&recorder, || {
            WorkLimit::new(WorkClass::SendTransaction, NonZeroUsize::new(1))
        });

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        let (error, lines) = capture_spans(|| {
            runtime.block_on(
                async {
                    let _held = limiter.admit().await.unwrap();
                    limiter.admit().await.unwrap_err()
                }
                .instrument(tracing::info_span!("test.work_admit_reject")),
            )
        });

        assert_eq!(error.code(), tonic::Code::Unavailable);
        let spans: Vec<_> =
            closed_spans_under(&lines, "work.admit", "test.work_admit_reject").collect();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0]["work_class"], "send_transaction");
        assert_eq!(spans[0]["limit"], 1);
        assert_eq!(spans[0]["otel.status_code"], "ERROR");
        assert_eq!(spans[0]["otel.status_description"], "admission timeout");

        let rejected = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .find(|(key, _, _, _)| key.key().name() == "ztreamer.service.work.rejected")
            .expect("rejection counter recorded");
        let label = rejected.0.key().labels().next().unwrap();
        assert_eq!(label.key(), "class");
        assert_eq!(label.value(), "send_transaction");
        assert_eq!(rejected.3, DebugValue::Counter(1));
    }
}
