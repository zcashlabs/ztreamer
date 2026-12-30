//! Post-quantum transparent address probing and UTXO decoding for a remote Zakura node.
//!
//! An indexed Zakura node serves PQ transparent coins as canonical `tu` addresses with an empty
//! `script` field in `getaddressutxos`.

use std::{
    collections::HashSet,
    fmt,
    sync::{Arc, Mutex, PoisonError},
};

use crate::{RpcError, ZakuraClient};
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use zakura_chain::{amount::Amount, parameters::Network, transparent};
use zakura_rpc::{
    client::{GetAddressBalanceRequest, GetAddressTxIdsRequest, Utxo},
    methods::{GetAddressUtxosRequest, UtxoAddress},
};
use ztreamer_backend::{
    AddressUtxo, AddressUtxoFilter, AddressUtxoOutput, BackendError, PqLock, TransparentAddress,
};

/// Public zero-commitment Bonsai lock used to probe whether the node's address index accepts PQ
/// transparent addresses.
const PROBE_LOCK: PqLock = PqLock { format: 0, scheme: 1, commitment: [0; 32] };

/// Probes whether `node` indexes PQ transparent addresses on `network`.
///
/// A non-retryable JSON-RPC error response indicates the node does not support PQ address lookups
/// and resolves to `Ok(false)`. Transport, warm-up, and decode failures propagate to the caller.
pub(crate) async fn probe(node: &ZakuraClient, network: &Network) -> Result<bool, RpcError> {
    let addresses = vec![TransparentAddress::pq(network, PROBE_LOCK).to_string()];
    // Each pair of gRPC methods uses a distinct Zakura RPC. A listener may expose only
    // a subset. Bound the history probe to one height, even on a long-running chain.
    let result = async {
        node.get_address_balance(&GetAddressBalanceRequest::new(addresses.clone())).await?;
        node.get_address_tx_ids(&GetAddressTxIdsRequest::new(addresses.clone(), Some(1), Some(1)))
            .await?;
        node.get_address_utxos(&GetAddressUtxosRequest::new(addresses, false)).await?;
        Ok(())
    }
    .await;
    match result {
        Ok(()) => Ok(true),
        Err(error @ RpcError::Rpc { .. }) if !error.is_retryable() => {
            tracing::info!(
                %error,
                "remote zakura does not index post-quantum transparent addresses"
            );
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Converts a `getaddressutxos` entry into an [`AddressUtxo`], validating that any PQ coin uses
/// an empty legacy script, matches `network`, carries a defined lock, and belongs to `requested`.
pub(crate) fn indexed_coin(
    utxo: &Utxo,
    network: &Network,
    requested: &HashSet<TransparentAddress>,
) -> Result<AddressUtxo, BackendError> {
    let (address, hash, index, lock_script, zatoshis, height) = utxo.into_parts();
    let value = Amount::try_from(zatoshis)?;
    let (address, output) = match address {
        UtxoAddress::Transparent(address) => (
            TransparentAddress::Legacy(address),
            AddressUtxoOutput::Legacy(transparent::Output { value, lock_script }),
        ),
        UtxoAddress::Pq(address) => {
            if !lock_script.as_raw_bytes().is_empty() || address.network_kind() != network.kind() {
                return Err(BackendError::Unexpected(
                    "remote zakura sent a PQ UTXO with a legacy script or wrong network".into(),
                ));
            }
            let coin = address.lock().ok_or_else(|| {
                BackendError::Unexpected("remote zakura sent an unknown PQ scheme".into())
            })?;
            let lock =
                PqLock::new(coin.parameters.format(), coin.parameters.scheme(), coin.commitment)
                    .ok_or_else(|| {
                        BackendError::Unexpected(format!(
                            "remote zakura sent an undefined PQ lock ({}, {})",
                            coin.parameters.format(),
                            coin.parameters.scheme(),
                        ))
                    })?;
            (TransparentAddress::pq(network, lock), AddressUtxoOutput::Pq { value, lock })
        }
    };
    if !requested.contains(&address) {
        return Err(BackendError::Unexpected(format!(
            "remote zakura returned an unrequested address {address}"
        )));
    }
    Ok(AddressUtxo {
        address,
        output,
        outpoint: transparent::OutPoint { hash, index: index.index() },
        height,
    })
}

/// Streaming [`DeserializeSeed`] for `getaddressutxos` that applies [`AddressUtxoFilter`] as each
/// element is parsed, avoiding materializing a full `Vec<Utxo>` or over-budget `Vec<AddressUtxo>`.
#[derive(Clone)]
pub(crate) struct FilteredUtxosSeed<'a> {
    network: &'a Network,
    requested: &'a HashSet<TransparentAddress>,
    filter: AddressUtxoFilter,
    abort_error: Arc<Mutex<Option<BackendError>>>,
}

impl<'a> FilteredUtxosSeed<'a> {
    pub(crate) fn new(
        network: &'a Network,
        requested: &'a HashSet<TransparentAddress>,
        filter: AddressUtxoFilter,
    ) -> Self {
        Self { network, requested, filter, abort_error: Arc::new(Mutex::new(None)) }
    }

    pub(crate) fn take_abort_error(&self) -> Option<BackendError> {
        self.abort_error.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    fn record_abort(&self, error: BackendError) {
        *self.abort_error.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
    }

    fn clear_abort(&self) {
        *self.abort_error.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl<'de> DeserializeSeed<'de> for FilteredUtxosSeed<'_> {
    type Value = Vec<AddressUtxo>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        self.clear_abort();
        deserializer.deserialize_any(FilteredUtxosVisitor { seed: self })
    }
}

struct FilteredUtxosVisitor<'a> {
    seed: FilteredUtxosSeed<'a>,
}

impl<'de> Visitor<'de> for FilteredUtxosVisitor<'_> {
    type Value = Vec<AddressUtxo>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a getaddressutxos array or object with a utxos array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        self.seed.deserialize_seq(seq)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut utxos = None;
        while let Some(key) = map.next_key::<String>()? {
            if key == "utxos" {
                utxos = Some(map.next_value_seed(UtxoArraySeed { seed: self.seed.clone() })?);
            } else {
                let _: IgnoredAny = map.next_value()?;
            }
        }
        utxos.ok_or_else(|| de::Error::missing_field("utxos"))
    }
}

struct UtxoArraySeed<'a> {
    seed: FilteredUtxosSeed<'a>,
}

impl<'de> DeserializeSeed<'de> for UtxoArraySeed<'_> {
    type Value = Vec<AddressUtxo>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_seq(UtxoArrayVisitor { seed: self.seed })
    }
}

struct UtxoArrayVisitor<'a> {
    seed: FilteredUtxosSeed<'a>,
}

impl<'de> Visitor<'de> for UtxoArrayVisitor<'_> {
    type Value = Vec<AddressUtxo>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a sequence of UTXO entries")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        self.seed.deserialize_seq(seq)
    }
}

impl FilteredUtxosSeed<'_> {
    fn deserialize_seq<'de, A: SeqAccess<'de>>(
        &self,
        mut seq: A,
    ) -> Result<Vec<AddressUtxo>, A::Error> {
        let mut kept = Vec::new();
        let mut total_bytes = 0usize;
        while let Some(utxo) = {
            if self.filter.max_entries.is_some_and(|limit| kept.len() >= limit) {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                return Ok(kept);
            }
            seq.next_element::<Utxo>()?
        } {
            if u64::from(utxo.height().0) < self.filter.start_height {
                continue;
            }
            let coin = match indexed_coin(&utxo, self.network, self.requested) {
                Ok(coin) => coin,
                Err(error) => {
                    let message = error.to_string();
                    self.record_abort(error);
                    return Err(de::Error::custom(message));
                }
            };
            total_bytes = total_bytes.saturating_add(coin.estimated_encoded_bytes());
            if let Some(limit) = self.filter.max_bytes
                && total_bytes > limit
            {
                let message = format!("UTXO response exceeds {limit} bytes");
                self.record_abort(BackendError::ResourceExhausted(message.clone()));
                return Err(de::Error::custom(message));
            }
            kept.push(coin);
        }
        Ok(kept)
    }
}
