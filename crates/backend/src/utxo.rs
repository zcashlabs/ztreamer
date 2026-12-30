//! Unspent transparent output shapes for legacy and post-quantum coins.

use zakura_chain::{
    amount::{Amount, NonNegative},
    block, transparent,
};

use crate::{PqLock, TransparentAddress};

/// Filter and resource bounds applied while materializing unspent transparent outputs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AddressUtxoFilter {
    /// Minimum block height to include (`0` includes all heights).
    pub start_height: u64,
    /// Maximum number of UTXOs to materialize (`None` means no entry count limit).
    pub max_entries: Option<usize>,
    /// Maximum cumulative estimated encoded response bytes (`None` means no byte limit).
    ///
    /// Exceeding this budget returns [`crate::BackendError::ResourceExhausted`] instead of
    /// materializing the remaining outputs.
    pub max_bytes: Option<usize>,
}

/// One unspent transparent output (legacy or post-quantum).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressUtxo {
    /// The address the output pays to.
    pub address: TransparentAddress,
    /// The transaction and index that identify the output.
    ///
    /// Legacy outputs occupy `0..n` and post-quantum outputs follow at `n + j`.
    pub outpoint: transparent::OutPoint,
    /// The output's value and locking data.
    pub output: AddressUtxoOutput,
    /// The height the transaction was mined at.
    pub height: block::Height,
}

impl AddressUtxo {
    /// Returns a conservative lower bound on the wire-encoded protobuf bytes of this UTXO
    /// (`GetAddressUtxosReply`), computed without allocation.
    ///
    /// Because this is guaranteed to be `<=` the actual protobuf `encoded_len`, backends can stop
    /// materializing outputs as soon as the running sum exceeds `max_bytes` without ever falsely
    /// rejecting a response that fits within the exact protobuf budget.
    pub fn estimated_encoded_bytes(&self) -> usize {
        // Legacy addresses are >= 34 bytes (+ 2 tag/len) + 34 bytes txid = 70 base bytes.
        // PQ addresses are >= 60 bytes (+ 2 tag/len) + 34 bytes txid + >= 36 bytes PqOutputData
        // = 132 base bytes.
        match &self.output {
            AddressUtxoOutput::Legacy(output) => {
                70usize.saturating_add(output.lock_script.as_raw_bytes().len())
            }
            AddressUtxoOutput::Pq { .. } => 132,
        }
    }
}

/// The value and locking data of an unspent transparent output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressUtxoOutput {
    /// A legacy P2PKH or P2SH output with its value and lock script.
    Legacy(transparent::Output),
    /// A v7 post-quantum transparent output (which has no legacy `scriptPubKey`).
    Pq {
        /// The output value in zatoshis.
        value: Amount<NonNegative>,
        /// The output's parameter set header and script commitment.
        lock: PqLock,
    },
}

impl AddressUtxoOutput {
    /// Returns the value of the output, in zatoshis.
    pub const fn value(&self) -> Amount<NonNegative> {
        match self {
            Self::Legacy(output) => output.value,
            Self::Pq { value, .. } => *value,
        }
    }
}
