//! Disk-staged range blob transfers for epochs exceeding the resident memory budget.
//!
//! Chunks stream directly from a [`RangeSource`] into an unlinked anonymous temporary file via
//! asynchronous buffered I/O while computing the BLAKE3 digest incrementally. If a transfer drops
//! mid-stream, fails digest checks, or is cancelled during shutdown, closing the unlinked file
//! descriptor immediately reclaims disk space even under abrupt termination.

use std::{fs, io};

use bytes::Bytes;
use tokio::io::{AsyncWriteExt as _, BufWriter};
use tokio_stream::StreamExt as _;
use tracing::warn;
use ztreamer_blocking::{BlockingTask, BlockingTaskCancelled};
use ztreamer_chain::codec::MAX_RANGE_BLOB_BYTES;
use ztreamer_snapshot::manifest_entry::{BlobDigest, BlobHasher, BlobMismatch, ManifestEntry};

use super::{ErrorChain, FetchError, RangeSource, Resume, ResumeRule, StalledResumes};
use crate::importer::budget::{StagedFileGuard, StagingDir};

/// Write buffer size for streaming range chunks to temporary files.
const STAGED_WRITE_BUF_BYTES: usize = 64 * 1024;

/// A range blob fetched by [`super::Fetcher`], backed either by heap memory (within the import
/// memory budget) or by an unlinked temporary file on disk.
#[derive(Debug)]
pub(crate) enum FetchedBlob {
    Memory(Bytes),
    File(StagedFile),
}

/// An unlinked temporary file holding a digest-verified range blob plus its accounting guard.
///
/// `file` is declared before `guard` so dropping closes the OS file descriptor before the
/// accounting counters decrement.
#[derive(Debug)]
pub(crate) struct StagedFile {
    file: fs::File,
    guard: StagedFileGuard,
}

impl StagedFile {
    /// Splits this staged file into its owned OS file handle and drop accounting guard.
    pub(crate) fn into_parts(self) -> (fs::File, StagedFileGuard) {
        (self.file, self.guard)
    }
}

/// Error returned while fetching a range blob into a staged temporary file.
#[derive(Debug, thiserror::Error)]
pub(crate) enum StageFetchError {
    /// The remote source failed or returned mismatched data.
    #[error(transparent)]
    Fetch(#[from] FetchError),
    /// Creating or writing the local temporary staging file failed.
    #[error("temporary staging file I/O failed")]
    Io(#[from] io::Error),
    /// The blocking thread pool stopped before creating the temporary file.
    #[error(transparent)]
    Cancelled(#[from] BlockingTaskCancelled),
}

/// Streams the range blob of `entry` from `source` into an unlinked temporary file inside
/// `staging`, resuming transient failures under `resume_rule` and verifying the incremental
/// BLAKE3 digest against `entry`.
#[tracing::instrument(
    name = "import.fetch_range_staged",
    level = "debug",
    skip_all,
    fields(start_height = entry.start_height, bytes = entry.blob_len, resumes = 0)
)]
pub(crate) async fn fetch_staged_blob(
    source: &dyn RangeSource,
    resume_rule: ResumeRule,
    entry: &ManifestEntry,
    staging: &StagingDir,
) -> Result<StagedFile, StageFetchError> {
    if entry.blob_len > MAX_RANGE_BLOB_BYTES {
        return Err(FetchError::Digest {
            start_height: entry.start_height,
            mismatch: BlobMismatch::Len { expected: MAX_RANGE_BLOB_BYTES, actual: entry.blob_len },
        }
        .into());
    }

    let dir = staging.dir().to_path_buf();
    let std_file = BlockingTask::spawn(move || tempfile::tempfile_in(&dir)).join().await??;
    let mut guard = staging.track_file();
    let mut writer =
        BufWriter::with_capacity(STAGED_WRITE_BUF_BYTES, tokio::fs::File::from_std(std_file));
    let mut hasher = BlobDigest::hasher();
    let mut written = 0_u64;
    let mut stalled = StalledResumes::from(resume_rule);
    let mut resumes = 0_u32;

    loop {
        let offset = written;
        let Err(error) =
            transfer_to_file(source, entry, &mut writer, &mut hasher, &mut written, &mut guard)
                .await
        else {
            break;
        };
        let fetch_error = match error {
            StageFetchError::Fetch(error) => error,
            other => return Err(other),
        };
        if written >= entry.blob_len {
            break;
        }
        let received = usize::try_from(written - offset).unwrap_or(usize::MAX);
        let resume =
            if fetch_error.is_retryable() { stalled.after(received) } else { Resume::Stop };
        let wait = match resume {
            Resume::Stop => return Err(StageFetchError::Fetch(fetch_error)),
            Resume::Now => None,
            Resume::After(wait) => Some(wait),
        };
        let (start_height, error) = (entry.start_height, ErrorChain(&fetch_error));
        warn!(
            %error,
            start_height,
            offset = written,
            received,
            ?wait,
            "staged range transfer stopped; resuming"
        );
        resumes += 1;
        tracing::Span::current().record("resumes", resumes);
        if let Some(wait) = wait {
            tokio::time::sleep(wait).await;
        }
    }

    writer.flush().await?;
    let file = writer.into_inner().into_std().await;
    entry
        .check_blob_digest(written, hasher.finalize())
        .map_err(|mismatch| FetchError::Digest { start_height: entry.start_height, mismatch })?;
    Ok(StagedFile { file, guard })
}

/// Appends chunks of `entry` from `*written` into `writer`, updating `hasher` and `guard` as each
/// chunk arrives. Rejects oversized streams before writing beyond `entry.blob_len`.
async fn transfer_to_file(
    source: &dyn RangeSource,
    entry: &ManifestEntry,
    writer: &mut BufWriter<tokio::fs::File>,
    hasher: &mut BlobHasher,
    written: &mut u64,
    guard: &mut StagedFileGuard,
) -> Result<(), StageFetchError> {
    let mut chunks = source.fetch_blob(entry, *written).await?;
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk?;
        let chunk_len = chunk.len() as u64;
        let next_len = written.saturating_add(chunk_len);
        if next_len > entry.blob_len {
            return Err(FetchError::Digest {
                start_height: entry.start_height,
                mismatch: BlobMismatch::Len { expected: entry.blob_len, actual: next_len },
            }
            .into());
        }
        writer.write_all(&chunk).await?;
        hasher.update(&chunk);
        *written = next_len;
        guard.add_bytes(chunk_len);
    }
    if *written < entry.blob_len {
        return Err(FetchError::EarlyEof {
            start_height: entry.start_height,
            received: *written,
            expected: entry.blob_len,
        }
        .into());
    }
    Ok(())
}
