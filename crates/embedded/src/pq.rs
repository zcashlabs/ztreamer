//! Post-quantum transparent address conversion and UTXO merging for
//! [`InProcessBackend`](crate::InProcessBackend).

use std::collections::HashSet;

use zakura_chain::{parameters::Network, transparent};
use zakura_state::{AddressUtxos, OutputLocation, PqKeyUtxos};
use ztreamer_backend::{
    AddressUtxo, AddressUtxoFilter, AddressUtxoOutput, BackendError, PqLock, TransparentAddress,
};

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

/// Lazily yields legacy UTXOs at or above `start_height` in chain [`OutputLocation`] order.
pub(crate) fn legacy_utxos_iter(
    utxos: &AddressUtxos,
    start_height: u64,
) -> impl Iterator<Item = (OutputLocation, AddressUtxo)> + '_ {
    utxos
        .utxos()
        .filter(move |(_, _, location, _)| u64::from(location.height().0) >= start_height)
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
}

/// Lazily yields PQ UTXOs at or above `start_height` in chain [`OutputLocation`] order.
pub(crate) fn pq_utxos_iter<'a>(
    network: &'a Network,
    utxos: &'a PqKeyUtxos,
    start_height: u64,
) -> impl Iterator<Item = (OutputLocation, AddressUtxo)> + 'a {
    utxos
        .utxos()
        .filter(move |(_, _, location)| u64::from(location.height().0) >= start_height)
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
}

/// Collects UTXOs from a chain-ordered iterator while enforcing `filter.max_entries` and
/// `filter.max_bytes` before materializing excess entries.
pub(crate) fn collect_filtered_utxos(
    iter: impl Iterator<Item = (OutputLocation, AddressUtxo)>,
    filter: AddressUtxoFilter,
) -> Result<Vec<AddressUtxo>, BackendError> {
    let mut kept = Vec::new();
    let mut total_bytes = 0usize;
    for (_, utxo) in iter {
        if filter.max_entries.is_some_and(|limit| kept.len() >= limit) {
            break;
        }
        total_bytes = total_bytes.saturating_add(utxo.estimated_encoded_bytes());
        if let Some(limit) = filter.max_bytes
            && total_bytes > limit
        {
            return Err(BackendError::ResourceExhausted(format!(
                "UTXO response exceeds {limit} bytes"
            )));
        }
        kept.push(utxo);
    }
    Ok(kept)
}

/// Lazily merges two chain-ordered UTXO iterators while enforcing `filter.max_entries` and
/// `filter.max_bytes` without materializing both full vectors up front.
pub(crate) fn merge_filtered_utxos(
    legacy: impl Iterator<Item = (OutputLocation, AddressUtxo)>,
    pq: impl Iterator<Item = (OutputLocation, AddressUtxo)>,
    filter: AddressUtxoFilter,
) -> Result<Vec<AddressUtxo>, BackendError> {
    let mut legacy = legacy.peekable();
    let mut pq = pq.peekable();
    let merged = std::iter::from_fn(move || match (legacy.peek(), pq.peek()) {
        (Some((l_loc, _)), Some((p_loc, _))) => {
            if l_loc <= p_loc {
                legacy.next()
            } else {
                pq.next()
            }
        }
        (Some(_), None) => legacy.next(),
        (None, Some(_)) => pq.next(),
        (None, None) => None,
    });
    collect_filtered_utxos(merged, filter)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use zakura_chain::{
        amount::{Amount, NonNegative},
        block, transaction, transparent,
    };
    use zakura_state::OutputLocation;

    use super::*;

    fn sample_utxo(height: u32, tx_idx: u16, out_idx: u32) -> (OutputLocation, AddressUtxo) {
        let loc = OutputLocation::from_usize(
            block::Height(height),
            usize::from(tx_idx),
            out_idx as usize,
        );
        let lock = PqLock::new(0, 1, [height as u8; 32]).unwrap();
        let utxo = AddressUtxo {
            address: TransparentAddress::pq(&Network::Mainnet, lock),
            outpoint: transparent::OutPoint {
                hash: transaction::Hash([height as u8; 32]),
                index: out_idx,
            },
            output: AddressUtxoOutput::Pq {
                value: Amount::<NonNegative>::try_from(1_000u64).unwrap(),
                lock,
            },
            height: block::Height(height),
        };
        (loc, utxo)
    }

    #[test]
    fn merge_filtered_utxos_stops_pulling_at_max_entries_and_max_bytes() {
        let pulled_legacy = Arc::new(AtomicUsize::new(0));
        let pulled_pq = Arc::new(AtomicUsize::new(0));

        let legacy_items = (1..=10u32).map({
            let count = Arc::clone(&pulled_legacy);
            move |h| {
                count.fetch_add(1, Ordering::SeqCst);
                sample_utxo(h * 2, 0, 0)
            }
        });
        let pq_items = (1..=10u32).map({
            let count = Arc::clone(&pulled_pq);
            move |h| {
                count.fetch_add(1, Ordering::SeqCst);
                sample_utxo(h * 2 + 1, 0, 0)
            }
        });

        let kept = merge_filtered_utxos(
            legacy_items,
            pq_items,
            AddressUtxoFilter { start_height: 0, max_entries: Some(2), max_bytes: None },
        )
        .unwrap();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].height, block::Height(2));
        assert_eq!(kept[1].height, block::Height(3));
        // Peekable pulls at most one lookahead item per side beyond the 2 returned items.
        assert!(pulled_legacy.load(Ordering::SeqCst) <= 3);
        assert!(pulled_pq.load(Ordering::SeqCst) <= 2);

        // Tight max_bytes aborts immediately without draining the remaining iterator items.
        let pulled_budget = Arc::new(AtomicUsize::new(0));
        let items = (1..=100u32).map({
            let count = Arc::clone(&pulled_budget);
            move |h| {
                count.fetch_add(1, Ordering::SeqCst);
                sample_utxo(h, 0, 0)
            }
        });
        let err = collect_filtered_utxos(
            items,
            AddressUtxoFilter {
                start_height: 0,
                max_entries: None,
                max_bytes: Some(kept[0].estimated_encoded_bytes()),
            },
        )
        .unwrap_err();
        assert!(matches!(err, BackendError::ResourceExhausted(_)));
        assert_eq!(pulled_budget.load(Ordering::SeqCst), 2);
    }
}
