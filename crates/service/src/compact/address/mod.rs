//! Transparent address requests: transaction lookups, balances, and UTXOs.

use std::{collections::HashSet, sync::Arc};

use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::Status;
use tracing::Instrument;
use zakura_chain::{block, serialization::ZcashSerialize as _};
use ztreamer_backend::{AddressUtxo, AddressUtxoOutput, TransparentAddress};
use ztreamer_protocol::proto;

use super::{CompactService, RpcStream};

const MAX_UTXO_ADDRESSES: usize = 1_000;

impl CompactService {
    pub(crate) async fn taddress_transactions(
        &self,
        request: proto::TransparentAddressBlockFilter,
    ) -> Result<RpcStream<proto::RawTransaction>, Status> {
        let address = self.parse_address(&request.address)?;
        let range =
            request.range.ok_or_else(|| Status::invalid_argument("block range is required"))?;
        let tip = self.zakura_tip().await?;
        let endpoint = |endpoint: Option<proto::BlockId>| -> Result<Option<u32>, Status> {
            endpoint
                .map(|block| {
                    u32::try_from(block.height)
                        .map_err(|_| Status::invalid_argument("block height exceeds u32"))
                })
                .transpose()
        };
        let start = endpoint(range.start)?.unwrap_or(0);
        let mut end = endpoint(range.end)?.unwrap_or(tip);
        if end == 0 {
            end = tip;
        }
        if start > end {
            return Err(Status::invalid_argument(format!(
                "start height {start} exceeds end height {end}"
            )));
        }
        let transactions = self
            .backend
            .address_transaction_ids(address, block::Height(start)..=block::Height(end))
            .await?;

        let backend = Arc::clone(&self.backend);
        let (sender, receiver) = mpsc::channel(1);
        let producer = async move {
            for hash in transactions {
                match backend.transaction(hash).await {
                    Ok(Some(mined)) => {
                        let Some(height) = mined.height.best_chain() else {
                            let _ = sender
                                .send(Err(Status::aborted(
                                    "transaction moved to a side chain during request",
                                )))
                                .await;
                            return;
                        };
                        if height.0 < start || height.0 > end {
                            let _ = sender
                                .send(Err(Status::aborted(format!(
                                    "transaction height {} outside requested range [{start}, {end}]",
                                    height.0
                                ))))
                                .await;
                            return;
                        }
                        let raw = match mined.transaction.zcash_serialize_to_vec() {
                            Ok(data) => proto::RawTransaction { data, height: u64::from(height.0) },
                            Err(error) => {
                                let _ = sender.send(Err(Status::internal(error.to_string()))).await;
                                return;
                            }
                        };
                        if sender.send(Ok(raw)).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) => {
                        let _ = sender
                            .send(Err(Status::aborted(
                                "Zakura address index referenced a transaction no longer in the best chain",
                            )))
                            .await;
                        return;
                    }
                    Err(error) => {
                        let _ = sender.send(Err(Status::from(error))).await;
                        return;
                    }
                }
            }
        };
        tokio::spawn(producer.in_current_span());
        Ok(Box::pin(ReceiverStream::new(receiver)))
    }

    pub(crate) async fn taddress_balance(
        &self,
        addresses: Vec<String>,
    ) -> Result<proto::Balance, Status> {
        if addresses.len() > MAX_UTXO_ADDRESSES {
            return Err(Status::invalid_argument(format!(
                "too many addresses: {} exceeds {MAX_UTXO_ADDRESSES}",
                addresses.len()
            )));
        }
        self.taddress_balance_parsed(self.parse_addresses(addresses)?).await
    }

    pub(crate) async fn taddress_balance_parsed(
        &self,
        addresses: HashSet<TransparentAddress>,
    ) -> Result<proto::Balance, Status> {
        let balance = self.backend.address_balance(addresses).await?;
        Ok(proto::Balance {
            value_zat: i64::try_from(u64::from(balance))
                .map_err(|_| Status::out_of_range("transparent balance exceeds i64"))?,
        })
    }

    pub(crate) async fn address_utxos(
        &self,
        request: proto::GetAddressUtxosArg,
    ) -> Result<Vec<proto::GetAddressUtxosReply>, Status> {
        if request.addresses.len() > MAX_UTXO_ADDRESSES {
            return Err(Status::invalid_argument(format!(
                "too many addresses: {} exceeds {MAX_UTXO_ADDRESSES}",
                request.addresses.len()
            )));
        }
        let addresses = self.parse_addresses(request.addresses)?;
        let utxos = self.backend.address_utxos(addresses).await?;
        let limit = usize::try_from(request.max_entries).unwrap_or(usize::MAX);
        utxos
            .into_iter()
            .filter(|utxo| u64::from(utxo.height.0) >= request.start_height)
            .take(if limit == 0 { usize::MAX } else { limit })
            .map(utxo_reply)
            .collect()
    }

    fn parse_addresses(
        &self,
        addresses: impl IntoIterator<Item = String>,
    ) -> Result<HashSet<TransparentAddress>, Status> {
        let network = self.backend.network();
        let mut parsed = HashSet::new();
        let mut saw_pq = false;
        for address in addresses {
            let addr = TransparentAddress::parse(&address, &network)
                .map_err(|error| Status::invalid_argument(error.to_string()))?;
            saw_pq |= addr.is_pq();
            parsed.insert(addr);
        }
        if saw_pq && !self.backend.supports_pq_transparent() {
            return Err(Status::unimplemented(
                "post-quantum transparent addresses are not supported by this backend",
            ));
        }
        Ok(parsed)
    }

    pub(crate) fn parse_address(&self, address: &str) -> Result<TransparentAddress, Status> {
        let parsed = TransparentAddress::parse(address, &self.backend.network())
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        if parsed.is_pq() && !self.backend.supports_pq_transparent() {
            return Err(Status::unimplemented(
                "post-quantum transparent addresses are not supported by this backend",
            ));
        }
        Ok(parsed)
    }

    async fn zakura_tip(&self) -> Result<u32, Status> {
        self.backend
            .tip_height()
            .await?
            .map(|height| height.0)
            .ok_or_else(|| Status::unavailable("Zakura chain is empty"))
    }
}

fn utxo_reply(utxo: AddressUtxo) -> Result<proto::GetAddressUtxosReply, Status> {
    let index = i32::try_from(utxo.outpoint.index)
        .map_err(|_| Status::out_of_range("transparent output index exceeds i32"))?;
    let value_zat = i64::try_from(u64::from(utxo.output.value()))
        .map_err(|_| Status::out_of_range("transparent output value exceeds i64"))?;
    let (script, pq) = match utxo.output {
        AddressUtxoOutput::Legacy(output) => (output.lock_script.as_raw_bytes().to_vec(), None),
        AddressUtxoOutput::Pq { lock, .. } => (
            Vec::new(),
            Some(proto::PqOutputData {
                format: u32::from(lock.format),
                scheme: u32::from(lock.scheme),
                commitment: lock.commitment.to_vec(),
            }),
        ),
    };
    Ok(proto::GetAddressUtxosReply {
        address: utxo.address.to_string(),
        txid: utxo.outpoint.hash.0.to_vec(),
        index,
        script,
        value_zat,
        height: u64::from(utxo.height.0),
        pq,
    })
}

#[cfg(test)]
mod tests;
