//! Post-quantum transparent address conversion and UTXO merging for
//! [`InProcessBackend`](crate::InProcessBackend).

use std::collections::HashSet;

use zakura_chain::{parameters::Network, transparent};
use zakura_state::{AddressUtxos, OutputLocation, PqKeyUtxos};
use ztreamer_backend::{AddressUtxo, AddressUtxoOutput, BackendError, PqLock, TransparentAddress};

/// Error returned when a caller queries a post-quantum transparent address while PQ support is
/// disabled on the embedded node.
pub(crate) fn pq_unimplemented() -> BackendError {
    BackendError::Unimplemented(
        "post-quantum transparent addresses are not enabled on this embedded node".into(),
    )
}

/// Converts a backend [`PqLock`] into Zakura's [`transparent::PqLock`].
pub(crate) fn to_zakura_lock(lock: PqLock) -> Result<transparent::PqLock, BackendError> {
    let parameters =
        transparent::PqParameters::from_header(lock.format, lock.scheme).ok_or_else(|| {
            BackendError::Unimplemented(format!(
                "unsupported post-quantum transparent parameter set ({}, {})",
                lock.format, lock.scheme
            ))
        })?;
    Ok(transparent::PqLock { parameters, commitment: lock.commitment })
}

/// Converts Zakura's [`transparent::PqLock`] into a backend [`PqLock`].
pub(crate) fn from_zakura_lock(lock: transparent::PqLock) -> PqLock {
    PqLock {
        format: lock.parameters.format(),
        scheme: lock.parameters.scheme(),
        commitment: lock.commitment,
    }
}

/// Partitions query addresses into legacy addresses and Zakura PQ locks.
///
/// Returns [`BackendError::Unimplemented`] if any PQ address is present while `supports_pq` is
/// `false`.
pub(crate) fn partition_addresses(
    addresses: HashSet<TransparentAddress>,
    supports_pq: bool,
) -> Result<(HashSet<transparent::Address>, HashSet<transparent::PqLock>), BackendError> {
    let mut legacy = HashSet::new();
    let mut pq = HashSet::new();
    for address in addresses {
        match address {
            TransparentAddress::Legacy(address) => {
                legacy.insert(address);
            }
            TransparentAddress::Pq { lock, .. } => {
                if !supports_pq {
                    return Err(pq_unimplemented());
                }
                pq.insert(to_zakura_lock(lock)?);
            }
        }
    }
    Ok((legacy, pq))
}

/// Maps Zakura's legacy [`AddressUtxos`] into [`AddressUtxo`] entries paired with their chain
/// [`OutputLocation`].
pub(crate) fn legacy_utxos_located(utxos: AddressUtxos) -> Vec<(OutputLocation, AddressUtxo)> {
    utxos
        .utxos()
        .map(|(address, txid, location, output)| {
            (
                *location,
                AddressUtxo {
                    address: TransparentAddress::Legacy(address),
                    outpoint: transparent::OutPoint {
                        hash: *txid,
                        index: location.output_index().index(),
                    },
                    output: AddressUtxoOutput::Legacy(output.clone()),
                    height: location.height(),
                },
            )
        })
        .collect()
}

/// Maps Zakura's [`PqKeyUtxos`] into [`AddressUtxo`] entries paired with their chain
/// [`OutputLocation`].
pub(crate) fn pq_utxos_located(
    network: &Network,
    utxos: PqKeyUtxos,
) -> Vec<(OutputLocation, AddressUtxo)> {
    utxos
        .utxos()
        .map(|(pq_output, txid, location)| {
            let lock = from_zakura_lock(pq_output.lock);
            (
                *location,
                AddressUtxo {
                    address: TransparentAddress::pq(network, lock),
                    outpoint: transparent::OutPoint {
                        hash: *txid,
                        index: location.output_index().index(),
                    },
                    output: AddressUtxoOutput::Pq { value: pq_output.value, lock },
                    height: location.height(),
                },
            )
        })
        .collect()
}

/// Merges legacy and post-quantum UTXOs in increasing chain [`OutputLocation`] order.
pub(crate) fn merge_utxos(
    mut legacy: Vec<(OutputLocation, AddressUtxo)>,
    pq: Vec<(OutputLocation, AddressUtxo)>,
) -> Vec<AddressUtxo> {
    legacy.extend(pq);
    legacy.sort_by_key(|(location, _)| *location);
    legacy.into_iter().map(|(_, utxo)| utxo).collect()
}
