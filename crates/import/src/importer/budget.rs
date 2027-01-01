//! Memory and temporary disk staging budgets for epoch imports.
//!
//! Normal epochs up to [`MAX_BLOB_BYTES_BEFORE_INSTALL`] reserve their exact declared byte length
//! from the in-memory semaphore and stay in heap [`bytes::Bytes`] buffers until install. Epochs
//! whose declared size exceeds the memory budget — such as large post-NU9 Ironwood epochs near or
//! above 2 GiB — reserve their exact declared byte length from the temporary disk staging budget
//! ([`MAX_STAGED_BYTES_BEFORE_INSTALL`]) instead, streaming chunks to unlinked temporary files in
//! the index directory so resident heap stays bounded without deadlocking or falsely rejecting
//! valid epochs.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use ztreamer_chain::codec::MAX_RANGE_BLOB_BYTES;

/// The resident heap byte budget for in-memory range blobs from fetch to install (2 GiB).
///
/// Epochs whose total declared blob length is at most this budget hold their blobs in heap memory
/// and acquire their exact declared bytes from this semaphore in height order. Larger valid epochs
/// (up to [`MAX_EPOCH_BLOB_BYTES`]) spill to unlinked temporary files on disk under
/// [`MAX_STAGED_BYTES_BEFORE_INSTALL`] instead of clamping this semaphore and exceeding the heap
/// budget.
pub const MAX_BLOB_BYTES_BEFORE_INSTALL: u64 = 2 << 30;

/// Explicit hard upper bound for the total declared blob bytes of one verification epoch (6 GiB).
///
/// A valid post-NU9 epoch holds at most `MAX_COMMITMENTS` (`1_000_000`) Ironwood outputs before
/// its closing range (~1.8–2 GiB at `1,690` bytes per opaque payload plus compact protobuf bytes),
/// plus one closing range crossing that threshold (at most [`MAX_RANGE_BLOB_BYTES`], ~3.73 GiB).
/// Setting this ceiling to 6 GiB safely accepts every valid post-NU9 epoch while rejecting
/// malicious peer declarations such as `MAX_RANGES × MAX_RANGE_BLOB_BYTES` (~40 GB) in
/// [`Importer::check_identity`](super::Importer) before any blob is fetched.
pub const MAX_EPOCH_BLOB_BYTES: u64 = 6 << 30;

/// Maximum total declared bytes staged in temporary files across all in-flight epochs (8 GiB).
///
/// Strictly at least [`MAX_EPOCH_BLOB_BYTES`] so a single maximum-sized valid epoch never
/// deadlocks waiting for staging space, while preventing concurrent large epochs from exhausting
/// local disk.
pub const MAX_STAGED_BYTES_BEFORE_INSTALL: u64 = 8 << 30;

const _: () = assert!(
    MAX_EPOCH_BLOB_BYTES >= MAX_RANGE_BLOB_BYTES,
    "MAX_EPOCH_BLOB_BYTES must allow at least one maximum-sized range"
);

const _: () = assert!(
    MAX_STAGED_BYTES_BEFORE_INSTALL >= MAX_EPOCH_BLOB_BYTES,
    "MAX_STAGED_BYTES_BEFORE_INSTALL must allow at least one maximum-sized epoch"
);

/// Page granularity used when a [`ByteBudget`] exceeds `u32::MAX` bytes.
const LARGE_BUDGET_UNIT_BYTES: u64 = 4_096;

/// Shared memory and temporary disk budgets for one [`Importer::run`](super::Importer::run).
#[derive(Debug)]
pub(crate) struct ImportBudgets {
    memory: ByteBudget,
    disk: ByteBudget,
    staging: StagingDir,
    stats: Arc<BudgetStats>,
}

impl ImportBudgets {
    /// Creates budgets with the given resident memory and disk staging limits, placing unlinked
    /// temporary files in `staging_dir`.
    pub(crate) fn new(
        memory_limit: u64,
        disk_limit: u64,
        staging_dir: PathBuf,
        stats: Arc<BudgetStats>,
    ) -> Self {
        let staging = StagingDir { dir: staging_dir, stats: Arc::clone(&stats) };
        Self {
            memory: ByteBudget::new(memory_limit),
            disk: ByteBudget::new(disk_limit),
            staging,
            stats,
        }
    }

    /// Reserves storage for one epoch of `epoch_bytes` declared blob bytes.
    ///
    /// Epochs at or below the memory budget reserve their exact bytes in the resident memory
    /// budget. Larger epochs reserve their exact bytes in the disk staging budget and fetch into
    /// unlinked temporary files. Neither semaphore is ever clamped.
    pub(crate) async fn reserve_epoch(&self, epoch_bytes: u64) -> EpochReservation {
        if let Some(permit) = self.memory.acquire(epoch_bytes).await {
            self.stats.add_memory_bytes(epoch_bytes);
            return EpochReservation::Memory {
                _reservation: MemoryReservation {
                    _permit: permit,
                    bytes: epoch_bytes,
                    stats: Arc::clone(&self.stats),
                },
            };
        }
        let permit = self
            .disk
            .acquire(epoch_bytes)
            .await
            .expect("`check_identity` limits every epoch to the staged disk budget");
        self.stats.staged_epochs.fetch_add(1, Ordering::Relaxed);
        EpochReservation::Disk(DiskReservation { _permit: permit, staging: self.staging.clone() })
    }
}

/// Reservation held by one in-flight epoch from fetch until install completes or the epoch drops.
#[derive(Debug)]
pub(crate) enum EpochReservation {
    /// Blobs stay in heap memory within the resident memory budget.
    Memory { _reservation: MemoryReservation },
    /// Blobs stream to unlinked temporary files within the disk staging budget.
    Disk(DiskReservation),
}

impl EpochReservation {
    /// Returns the staging directory when this epoch must spill blobs to temporary files, or
    /// `None` when it fits inside the resident memory budget.
    pub(crate) const fn staging(&self) -> Option<&StagingDir> {
        match self {
            Self::Memory { .. } => None,
            Self::Disk(disk) => Some(&disk.staging),
        }
    }
}

/// Resident heap reservation for one in-memory epoch.
#[derive(Debug)]
pub(crate) struct MemoryReservation {
    _permit: OwnedSemaphorePermit,
    bytes: u64,
    stats: Arc<BudgetStats>,
}

impl Drop for MemoryReservation {
    fn drop(&mut self) {
        self.stats.sub_memory_bytes(self.bytes);
    }
}

/// Temporary disk staging reservation for one disk-staged epoch.
#[derive(Debug)]
pub(crate) struct DiskReservation {
    _permit: OwnedSemaphorePermit,
    staging: StagingDir,
}

/// Directory and live accounting handle for unlinked temporary staged range files.
#[derive(Clone, Debug)]
pub(crate) struct StagingDir {
    dir: PathBuf,
    stats: Arc<BudgetStats>,
}

impl StagingDir {
    /// Directory where unlinked temporary files are created.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Registers one new staged temporary file until the returned guard drops.
    pub(crate) fn track_file(&self) -> StagedFileGuard {
        let active = self.stats.active_staged_files.fetch_add(1, Ordering::Relaxed) + 1;
        record_max_usize(&self.stats.peak_staged_files, active);
        StagedFileGuard { stats: Arc::clone(&self.stats), bytes: 0 }
    }
}

/// Drop guard tracking one active staged temporary file and its written byte count.
#[derive(Debug)]
pub(crate) struct StagedFileGuard {
    stats: Arc<BudgetStats>,
    bytes: u64,
}

impl StagedFileGuard {
    /// Records `additional` bytes written to the underlying temporary file.
    pub(crate) fn add_bytes(&mut self, additional: u64) {
        self.bytes = self.bytes.saturating_add(additional);
        let active =
            self.stats.active_staged_bytes.fetch_add(additional, Ordering::Relaxed) + additional;
        record_max_u64(&self.stats.peak_staged_bytes, active);
    }
}

impl Drop for StagedFileGuard {
    fn drop(&mut self) {
        self.stats.active_staged_bytes.fetch_sub(self.bytes, Ordering::Relaxed);
        self.stats.active_staged_files.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Live and peak memory/disk accounting counters for an import run.
#[derive(Debug, Default)]
pub(crate) struct BudgetStats {
    active_memory_bytes: AtomicU64,
    peak_memory_bytes: AtomicU64,
    active_staged_bytes: AtomicU64,
    peak_staged_bytes: AtomicU64,
    active_staged_files: AtomicUsize,
    peak_staged_files: AtomicUsize,
    staged_epochs: AtomicUsize,
}

impl BudgetStats {
    fn add_memory_bytes(&self, bytes: u64) {
        let active = self.active_memory_bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
        record_max_u64(&self.peak_memory_bytes, active);
    }

    fn sub_memory_bytes(&self, bytes: u64) {
        self.active_memory_bytes.fetch_sub(bytes, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> BudgetStatsSnapshot {
        BudgetStatsSnapshot {
            active_memory_bytes: self.active_memory_bytes.load(Ordering::Relaxed),
            peak_memory_bytes: self.peak_memory_bytes.load(Ordering::Relaxed),
            active_staged_bytes: self.active_staged_bytes.load(Ordering::Relaxed),
            peak_staged_bytes: self.peak_staged_bytes.load(Ordering::Relaxed),
            active_staged_files: self.active_staged_files.load(Ordering::Relaxed),
            peak_staged_files: self.peak_staged_files.load(Ordering::Relaxed),
            staged_epochs: self.staged_epochs.load(Ordering::Relaxed),
        }
    }
}

/// Point-in-time snapshot of [`BudgetStats`] for tests.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BudgetStatsSnapshot {
    pub(crate) active_memory_bytes: u64,
    pub(crate) peak_memory_bytes: u64,
    pub(crate) active_staged_bytes: u64,
    pub(crate) peak_staged_bytes: u64,
    pub(crate) active_staged_files: usize,
    pub(crate) peak_staged_files: usize,
    pub(crate) staged_epochs: usize,
}

/// Fair FIFO semaphore over a byte ceiling, supporting ceilings above `u32::MAX` without clamping.
#[derive(Debug)]
struct ByteBudget {
    limit: u64,
    unit: u64,
    permits: Arc<Semaphore>,
}

impl ByteBudget {
    fn new(limit: u64) -> Self {
        let unit = if limit <= u64::from(u32::MAX) { 1 } else { LARGE_BUDGET_UNIT_BYTES };
        let capacity =
            usize::try_from(limit.div_ceil(unit)).expect("budget permit count fits in usize");
        Self { limit, unit, permits: Arc::new(Semaphore::new(capacity)) }
    }

    /// Acquires `bytes` permits from this budget, or returns `None` when `bytes > self.limit`.
    async fn acquire(&self, bytes: u64) -> Option<OwnedSemaphorePermit> {
        if bytes > self.limit {
            return None;
        }
        let units = u32::try_from(bytes.div_ceil(self.unit))
            .expect("permit units bounded by budget capacity fit in u32");
        Some(
            Arc::clone(&self.permits)
                .acquire_many_owned(units)
                .await
                .expect("a byte budget semaphore is never closed"),
        )
    }
}

fn record_max_u64(peak: &AtomicU64, value: u64) {
    peak.fetch_max(value, Ordering::Relaxed);
}

fn record_max_usize(peak: &AtomicUsize, value: usize) {
    peak.fetch_max(value, Ordering::Relaxed);
}
