//! Range blobs that passed the checks of an install that do not need the index.
//!
//! [`Index::install_sealed_range`](super::Index::install_sealed_range) checks a blob in two
//! parts:
//!
//! 1. The checks that need only the blob and its manifest entry: the length and the BLAKE3
//!    digest, the envelope, the decode of each record, the rules of
//!    [`CompactBlockRecord::encode`], and the links and the tree sizes from each record to the
//!    next record.
//! 2. The checks that need the index: the order of the install, no mutable rows, the link and
//!    the tree sizes of the first record against the tip, the `range_meta` row against the blob,
//!    and no duplicate block hash.
//!
//! [`CheckedRange::check`] does part 1, for example on a thread pool before the install.
//! [`Index::install_checked_range`](super::Index::install_checked_range) then does only part 2.
//! It does not calculate the digest and does not decode a record. The serial install thus
//! does not do part 1 again.
//!
//! Only [`CheckedRange::check`], [`CheckedRange::check_with`], [`CheckedRange::check_file`],
//! and [`CheckedRange::check_file_with`] make a [`CheckedRange`]. Thus each value is a proof
//! that the indexer did part 1 on its bytes. In-memory blobs use immutable [`Bytes`];
//! file-backed blobs exclusively own an unlinked temporary [`File`], so external paths cannot
//! mutate them after the check.

use std::{
    convert::Infallible,
    fmt,
    fs::File,
    io::{self, BufReader, Read as _, Seek as _, SeekFrom},
    sync::Mutex,
};

use heed::RwTxn;
use prost::bytes::Bytes;
use zakura_chain::block;

use super::{
    BlockId, IndexError,
    tables::{FirstLink, RangeChain, SealedRange, SealedRanges},
};
use ztreamer_chain::codec::{
    CodecError, CompactBlockRecord, RANGE_HEADER_BYTES, RANGE_SIZE, RangeDecoder, RangeHeader,
    TreeSizes,
};
use ztreamer_snapshot::manifest_entry::{BlobDigest, BlobMismatch, ManifestEntry};

/// Streaming read buffer size used for file-backed digest verification and record decoding.
const STREAM_BUF_BYTES: usize = 64 * 1024;

/// A range blob that passed the checks of an install that do not need the index. The module
/// docs give the checks.
pub struct CheckedRange {
    blob: CheckedBlob,
    blob_digest: BlobDigest,
    start: u32,
    chain: RangeChain,
}

enum CheckedBlob {
    Memory(Bytes),
    File { file: Mutex<File>, len: u64, header: RangeHeader },
}

impl CheckedRange {
    /// Checks `blob` against `entry` and the rules of a sealed range. Part 1 of the module docs
    /// gives the checks, in their order.
    pub fn check(blob: Bytes, entry: &ManifestEntry) -> Result<Self, RangeCheckError<Infallible>> {
        Self::check_with(blob, entry, |_| Ok(()))
    }

    /// [`CheckedRange::check`], and `visit` each record in height order. `visit` gets a record
    /// after its decode and the rules of [`CompactBlockRecord::encode`], and before the check of
    /// its link to the record below it. Thus a caller can do stricter checks first, with its own
    /// errors. An error of `visit` stops the check.
    pub fn check_with<E>(
        blob: Bytes,
        entry: &ManifestEntry,
        visit: impl FnMut(&CompactBlockRecord) -> Result<(), E>,
    ) -> Result<Self, RangeCheckError<E>> {
        entry.check_blob(&blob).map_err(RangeCheckError::Blob)?;
        let range = SealedRange::from_envelope(&blob).map_err(RangeCheckError::Envelope)?;
        let (start, chain) = (range.start(), range.check_chain_with(None, visit)?);
        Ok(Self { blob: CheckedBlob::Memory(blob), blob_digest: entry.blob_digest, start, chain })
    }

    /// Streaming equivalent of [`CheckedRange::check`] for a range blob staged in an owned
    /// temporary [`File`], keeping heap allocation bounded to one record at a time.
    pub fn check_file(
        file: File,
        entry: &ManifestEntry,
    ) -> Result<Self, FileCheckError<Infallible>> {
        Self::check_file_with(file, entry, |_| Ok(()))
    }

    /// Streaming equivalent of [`CheckedRange::check_with`] for a range blob staged in an owned
    /// temporary [`File`].
    ///
    /// Computes the BLAKE3 digest in bounded chunks first (matching [`CheckedRange::check_with`]'s
    /// error order), then validates the header and decodes records sequentially one slot at a time
    /// without loading the entire blob into memory.
    pub fn check_file_with<E>(
        mut file: File,
        entry: &ManifestEntry,
        mut visit: impl FnMut(&CompactBlockRecord) -> Result<(), E>,
    ) -> Result<Self, FileCheckError<E>> {
        let file_len = file.metadata()?.len();
        if file_len != entry.blob_len {
            return Err(FileCheckError::Check(RangeCheckError::Blob(BlobMismatch::Len {
                expected: entry.blob_len,
                actual: file_len,
            })));
        }
        file.seek(SeekFrom::Start(0))?;
        let mut hasher = BlobDigest::hasher();
        let mut buf = [0u8; STREAM_BUF_BYTES];
        let mut read_total = 0u64;
        loop {
            let read = file.read(&mut buf)?;
            if read == 0 {
                break;
            }
            hasher.update(&buf[..read]);
            read_total = read_total.saturating_add(read as u64);
        }
        entry
            .check_blob_digest(read_total, hasher.finalize())
            .map_err(|mismatch| FileCheckError::Check(RangeCheckError::Blob(mismatch)))?;

        file.seek(SeekFrom::Start(0))?;
        let mut reader = BufReader::with_capacity(STREAM_BUF_BYTES, &mut file);
        let header_len = usize::try_from(file_len.min(RANGE_HEADER_BYTES as u64))
            .expect("RANGE_HEADER_BYTES fits in usize");
        let mut header_buf = vec![0u8; header_len];
        reader.read_exact(&mut header_buf)?;
        let header = RangeHeader::parse(&header_buf, file_len)
            .map_err(|source| FileCheckError::Check(RangeCheckError::Envelope(source)))?;
        let range_version = header.version();
        let start = header.start();

        let mut ids = Vec::with_capacity(RANGE_SIZE as usize);
        let mut slot_buf = Vec::new();
        let mut canonical = Vec::new();
        let (mut below, mut first, mut last): (Option<(block::Hash, TreeSizes)>, _, _) =
            (None, None, None);
        for index in 0..RANGE_SIZE as usize {
            let height = start.saturating_add(index as u32);
            let (_, slot_len) = header.record_span(index).map_err(|source| {
                FileCheckError::Check(RangeCheckError::Record { height, source })
            })?;
            slot_buf.resize(slot_len, 0);
            reader.read_exact(&mut slot_buf)?;
            let record = header
                .decode_slot(index, &slot_buf)
                .and_then(|(raw, record)| {
                    canonical.clear();
                    record.encode_for_range_version(range_version, &mut canonical)?;
                    if canonical.as_slice() != raw {
                        return Err(CodecError::InvalidRecord);
                    }
                    Ok(record)
                })
                .map_err(|source| {
                    FileCheckError::Check(RangeCheckError::Record { height, source })
                })?;
            visit(&record).map_err(|err| FileCheckError::Check(RangeCheckError::Visit(err)))?;
            if record.height != height
                || below.is_some_and(|(previous_hash, previous_sizes)| {
                    record.previous_hash != previous_hash
                        || !record.end_tree_sizes.follows(previous_sizes)
                })
            {
                return Err(FileCheckError::Check(RangeCheckError::Chain { height }));
            }
            ids.push(BlockId::new(height, record.hash));
            below = Some((record.hash, record.end_tree_sizes));
            first.get_or_insert(FirstLink {
                previous_hash: record.previous_hash,
                tree_sizes: record.end_tree_sizes,
            });
            last = Some(record);
        }
        drop(reader);
        let (first, last) = first.zip(last).expect("a range holds RANGE_SIZE records");
        let chain = RangeChain { range_version, ids, first, last };
        Ok(Self {
            blob: CheckedBlob::File { file: Mutex::new(file), len: file_len, header },
            blob_digest: entry.blob_digest,
            start,
            chain,
        })
    }

    /// The range blob format version (`1`/`2` legacy pre-JoinSplit or `3`/`4` self-contained).
    pub const fn range_version(&self) -> u8 {
        self.chain.range_version
    }

    /// The first height of the range, from the envelope of the blob.
    pub const fn start(&self) -> u32 {
        self.start
    }

    /// The byte length of the packed range blob.
    pub const fn len(&self) -> u64 {
        match &self.blob {
            CheckedBlob::Memory(bytes) => bytes.len() as u64,
            CheckedBlob::File { len, .. } => *len,
        }
    }

    /// Returns `true` if the blob has zero bytes.
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes of the blob when backed by memory, or `None` when staged in a temporary file.
    pub const fn blob(&self) -> Option<&Bytes> {
        match &self.blob {
            CheckedBlob::Memory(bytes) => Some(bytes),
            CheckedBlob::File { .. } => None,
        }
    }

    /// Reads the raw stored bytes of the single record at `index` (`0..RANGE_SIZE`) without
    /// loading a file-backed range blob into memory.
    pub fn record_bytes(&self, index: usize) -> Result<Vec<u8>, IndexError> {
        match &self.blob {
            CheckedBlob::Memory(bytes) => {
                Ok(RangeDecoder::new_trusted(bytes)?.record_bytes(index)?.to_vec())
            }
            CheckedBlob::File { file, header, .. } => {
                let (file_offset, slot_len) = header.record_span(index)?;
                let mut slot = vec![0u8; slot_len];
                let mut guard = file.lock().expect("staged range file mutex poisoned");
                guard.seek(SeekFrom::Start(file_offset))?;
                guard.read_exact(&mut slot)?;
                drop(guard);
                Ok(header.slot_record_bytes(&slot)?.to_vec())
            }
        }
    }

    /// Checks that `entry` gives the length and the digest of the blob. It checks the length
    /// first, as [`ManifestEntry::check_blob`] does. It does not calculate the digest again.
    pub(crate) fn check_entry_blob(&self, entry: &ManifestEntry) -> Result<(), BlobMismatch> {
        let actual = self.len();
        if entry.blob_len != actual {
            return Err(BlobMismatch::Len { expected: entry.blob_len, actual });
        }
        (entry.blob_digest == self.blob_digest).then_some(()).ok_or(BlobMismatch::Digest)
    }

    /// The id of each block, the first link and the last record.
    pub(crate) const fn chain(&self) -> &RangeChain {
        &self.chain
    }

    /// Writes the blob into `table` at `start`, streaming directly from disk into LMDB when
    /// file-backed.
    pub(crate) fn write_to_table(
        &self,
        txn: &mut RwTxn<'_>,
        table: SealedRanges,
        start: u32,
    ) -> Result<(), IndexError> {
        match &self.blob {
            CheckedBlob::Memory(bytes) => table.put(txn, start, bytes),
            CheckedBlob::File { file, len, .. } => {
                let len = usize::try_from(*len).map_err(|_| CodecError::Length)?;
                let mut guard = file.lock().expect("staged range file mutex poisoned");
                guard.seek(SeekFrom::Start(0))?;
                table.put_from_reader(txn, start, len, &mut *guard)
            }
        }
    }
}

impl fmt::Debug for CheckedRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let last = &self.chain.last;
        f.debug_struct("CheckedRange")
            .field("start", &self.start)
            .field("len", &self.len())
            .field("staged_file", &matches!(self.blob, CheckedBlob::File { .. }))
            .field("end", &BlockId::new(last.height, last.hash))
            .finish_non_exhaustive()
    }
}

/// Why a file-backed range blob failed [`CheckedRange::check_file`] or
/// [`CheckedRange::check_file_with`].
#[derive(Debug, thiserror::Error)]
pub enum FileCheckError<E> {
    /// Reading the staged range file failed.
    #[error("staged range file read failed")]
    Io(#[from] io::Error),
    /// The blob failed a range check.
    #[error(transparent)]
    Check(#[from] RangeCheckError<E>),
}

/// Why a blob is not a [`CheckedRange`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum RangeCheckError<E> {
    /// The blob does not have the length or the digest of the entry.
    #[error("blob does not match its manifest entry")]
    Blob(#[source] BlobMismatch),
    /// The envelope or the offset table of the blob does not decode.
    #[error("range envelope does not decode")]
    Envelope(#[source] CodecError),
    /// The record at `height` does not decode, or it does not obey the rules of
    /// [`CompactBlockRecord::encode`].
    #[error("record {height} does not decode")]
    Record {
        /// The height of the record: the range start plus its position.
        height: u32,
        /// Why the record does not decode.
        #[source]
        source: CodecError,
    },
    /// The record at `height` does not link to the record below it, or its tree sizes are
    /// smaller.
    #[error("record {height} does not continue the chain")]
    Chain {
        /// The height of the record.
        height: u32,
    },
    /// `visit` refused the record.
    #[error(transparent)]
    Visit(E),
}

impl RangeCheckError<Infallible> {
    /// The error of an install of the range at `start` that failed this check.
    pub(crate) fn into_index_error(self, start: u32) -> IndexError {
        match self {
            Self::Blob(mismatch) => IndexError::Blob { start, mismatch },
            Self::Envelope(source) | Self::Record { source, .. } => source.into(),
            Self::Chain { height } => IndexError::RangeBlob { height },
            Self::Visit(never) => match never {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ztreamer_chain::{
        codec::{RANGE_SIZE, TreeSizes, encode_range, encode_range_from_bytes},
        test_utils::{encode_with_unshielded_transaction, hash, mixed_records},
    };

    /// The records of the range at 0, and their blob.
    fn first_range() -> (Vec<CompactBlockRecord>, Bytes) {
        let records = mixed_records(RANGE_SIZE);
        let blob = encode_range(&records).unwrap().into();
        (records, blob)
    }

    /// `blob` with the encoding of the record at `height` changed by `change`. The encoding
    /// keeps its length. Thus the range encoder does not see the change.
    fn with_changed_record(
        blob: &[u8],
        records: &[CompactBlockRecord],
        height: usize,
        change: impl FnOnce(&mut CompactBlockRecord),
    ) -> Bytes {
        let good = records[height].encode().unwrap();
        let mut bad = records[height].clone();
        change(&mut bad);
        let bad = bad.encode().unwrap();
        assert_eq!(bad.len(), good.len());
        let mut blob = blob.to_vec();
        let at = blob.windows(good.len()).position(|bytes| bytes == good).unwrap();
        blob[at..at + good.len()].copy_from_slice(&bad);
        blob.into()
    }

    /// Checks `blob` against an entry that gives its length and digest.
    fn check(
        records: &[CompactBlockRecord],
        blob: Bytes,
    ) -> Result<CheckedRange, RangeCheckError<Infallible>> {
        let entry = ManifestEntry::from_records_and_blob(records, &blob);
        CheckedRange::check(blob, &entry)
    }

    #[test]
    fn a_range_checks_and_keeps_its_chain() {
        let (records, blob) = first_range();
        let entry = ManifestEntry::from_records_and_blob(&records, &blob);
        let mut visited = Vec::new();

        let range = CheckedRange::check_with(blob.clone(), &entry, |record| {
            visited.push(record.height);
            Ok::<_, Infallible>(())
        })
        .unwrap();

        assert_eq!(visited, (0..RANGE_SIZE).collect::<Vec<_>>());
        assert_eq!((range.start(), range.blob()), (0, Some(&blob)));
        assert_eq!(range.check_entry_blob(&entry), Ok(()));
        let chain = range.chain();
        assert_eq!(chain.ids.len(), RANGE_SIZE as usize);
        assert_eq!(chain.ids[500], BlockId::new(500, hash(500)));
        assert_eq!(chain.first.previous_hash, records[0].previous_hash);
        assert_eq!(chain.first.tree_sizes, records[0].end_tree_sizes);
        assert_eq!(chain.last, records[999]);
    }

    #[test]
    fn a_blob_that_is_not_the_entry_blob_is_refused_before_the_decode() {
        let (records, blob) = first_range();
        let entry = ManifestEntry::from_records_and_blob(&records, &blob);

        let short = blob.slice(..blob.len() - 1);
        let (expected, actual) = (blob.len() as u64, blob.len() as u64 - 1);
        assert_eq!(
            CheckedRange::check(short, &entry).unwrap_err(),
            RangeCheckError::Blob(BlobMismatch::Len { expected, actual })
        );
        let mut flipped = blob.to_vec();
        flipped[0] ^= 1;
        assert_eq!(
            CheckedRange::check(flipped.into(), &entry).unwrap_err(),
            RangeCheckError::Blob(BlobMismatch::Digest)
        );

        // The entry also binds the proof: another entry gives another length or digest.
        let range = CheckedRange::check(blob, &entry).unwrap();
        let other = ManifestEntry { blob_digest: BlobDigest::hash(b"other"), ..entry.clone() };
        assert_eq!(range.check_entry_blob(&other), Err(BlobMismatch::Digest));
        let longer = ManifestEntry { blob_len: entry.blob_len + 1, ..entry };
        assert!(matches!(range.check_entry_blob(&longer), Err(BlobMismatch::Len { .. })));
    }

    #[test]
    fn a_range_that_does_not_decode_is_refused() {
        let (records, blob) = first_range();

        // Another range format version.
        let mut version = blob.to_vec();
        version[0] = ztreamer_chain::codec::RANGE_FORMAT_VERSION + 1;
        assert!(matches!(
            check(&records, version.into()),
            Err(RangeCheckError::Envelope(CodecError::Version { .. }))
        ));

        // A transaction without shielded data at 500.
        let mut parts: Vec<_> = records.iter().map(|record| record.encode().unwrap()).collect();
        parts[500] = encode_with_unshielded_transaction(&records[500]);
        let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        let unshielded = encode_range_from_bytes(&parts).unwrap();
        assert_eq!(
            check(&records, unshielded.into()).unwrap_err(),
            RangeCheckError::Record { height: 500, source: CodecError::InvalidRecord }
        );
    }

    #[test]
    fn a_record_that_does_not_continue_the_chain_is_refused() {
        let (records, blob) = first_range();

        let unlinked = with_changed_record(&blob, &records, 500, |record| {
            record.previous_hash = block_hash(9);
        });
        assert_eq!(check(&records, unlinked).unwrap_err(), RangeCheckError::Chain { height: 500 });
        // The range encoder does not check the tree sizes.
        let mut smaller = records.clone();
        smaller[500].end_tree_sizes = TreeSizes::default();
        assert!(records[499].end_tree_sizes.total() > 0);
        let smaller = encode_range(&smaller).unwrap().into();
        assert_eq!(check(&records, smaller).unwrap_err(), RangeCheckError::Chain { height: 500 });

        // The first record has no block below it in the blob. The install checks its link.
        let mut first_unlinked = records.clone();
        first_unlinked[0].previous_hash = block_hash(9);
        let range = check(&records, encode_range(&first_unlinked).unwrap().into()).unwrap();
        assert_eq!(range.chain().first.previous_hash, block_hash(9));
    }

    #[test]
    fn a_visit_error_stops_the_check_before_the_link_check() {
        let (records, blob) = first_range();
        let entry = ManifestEntry::from_records_and_blob(&records, &blob);
        let unlinked = with_changed_record(&blob, &records, 500, |record| {
            record.previous_hash = block_hash(9);
        });
        let entry_unlinked = ManifestEntry::from_records_and_blob(&records, &unlinked);
        let refuse_at_500 = |record: &CompactBlockRecord| match record.height {
            500 => Err("refused"),
            _ => Ok(()),
        };

        assert_eq!(
            CheckedRange::check_with(blob, &entry, refuse_at_500).unwrap_err(),
            RangeCheckError::Visit("refused")
        );
        assert_eq!(
            CheckedRange::check_with(unlinked, &entry_unlinked, refuse_at_500).unwrap_err(),
            RangeCheckError::Visit("refused")
        );
    }

    fn block_hash(byte: u8) -> zakura_chain::block::Hash {
        zakura_chain::block::Hash([byte; 32])
    }

    #[test]
    fn check_file_verifies_streams_and_reads_single_records() {
        use std::io::Write as _;

        let (records, blob) = first_range();
        let entry = ManifestEntry::from_records_and_blob(&records, &blob);
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&blob).unwrap();

        let range = CheckedRange::check_file(file, &entry).unwrap();
        assert_eq!((range.start(), range.len(), range.blob()), (0, blob.len() as u64, None));
        assert_eq!(range.check_entry_blob(&entry), Ok(()));
        assert_eq!(range.record_bytes(500).unwrap(), records[500].encode().unwrap());

        // Digest mismatch on a staged file fails before envelope/record decoding.
        let mut bad_file = tempfile::tempfile().unwrap();
        let mut flipped = blob.to_vec();
        flipped[0] ^= 1;
        bad_file.write_all(&flipped).unwrap();
        assert!(matches!(
            CheckedRange::check_file(bad_file, &entry),
            Err(FileCheckError::Check(RangeCheckError::Blob(BlobMismatch::Digest)))
        ));

        // Length mismatch on a staged file fails before digest hashing.
        let mut short_file = tempfile::tempfile().unwrap();
        short_file.write_all(&blob[..blob.len() - 1]).unwrap();
        assert!(matches!(
            CheckedRange::check_file(short_file, &entry),
            Err(FileCheckError::Check(RangeCheckError::Blob(BlobMismatch::Len { .. })))
        ));
    }
}
