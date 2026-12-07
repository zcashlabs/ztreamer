//! Block and block-range requests, served from the volatile head and the compact index. A
//! block request by height above the visible tip is served from the node.

mod node;

use std::sync::Arc;

use tokio_stream::StreamExt;
use tonic::Status;
use zakura_chain::block;
use ztreamer_backend::BlockHandle;
use ztreamer_chain::codec::{EncodedBlockRecord, ProtobufBlockRecord, StoredBlock};
use ztreamer_index::index::IndexError;
use ztreamer_protocol::{EncodedCompactBlock, proto};

use self::node::node_record;
use super::{
    BlockKey, CompactService, RpcStream, ensure_ready, reorganized, work_limit::WorkClass,
};
use crate::project::{PoolSelection, add_transparent_txs, project_block};

impl CompactService {
    /// Returns a decoded block, optionally projected to nullifiers.
    ///
    /// Per `service.proto`, full `GetBlock` responses include both legacy transparent and (when
    /// enabled on the backend) post-quantum transparent inputs and outputs.
    pub async fn block(
        &self,
        request: proto::BlockId,
        nullifiers: bool,
    ) -> Result<proto::CompactBlock, Status> {
        let (record, node_full) = self.block_with_handle::<ProtobufBlockRecord>(request).await?;
        let pools = PoolSelection::from_request(&[]).expect("empty pool selection is valid");
        let mut projected = project_block(record.0, pools, nullifiers);
        if !nullifiers {
            let full = match node_full {
                Some(handle) => Some(handle),
                None => {
                    let hash = block::Hash(
                        projected
                            .hash
                            .as_slice()
                            .try_into()
                            .map_err(|_| Status::internal("invalid compact block hash"))?,
                    );
                    self.backend.block(hash).await?
                }
            };
            if let Some(full) = full {
                add_transparent_txs(
                    &mut projected,
                    full.view().transactions(),
                    true,
                    self.backend.supports_pq_transparent(),
                );
            }
        }
        Ok(projected)
    }

    /// Answers `GetBlock`, or `GetBlockNullifiers` when `nullifiers` is set.
    pub async fn encoded_block(
        &self,
        request: proto::BlockId,
        nullifiers: bool,
    ) -> Result<EncodedCompactBlock, Status> {
        if !nullifiers {
            return self.block(request, false).await.map(Into::into);
        }
        let (block, _) = self.block_with_handle::<EncodedBlockRecord>(request).await?;
        PoolSelection::from_nullifier_request(&[])
            .expect("empty pool selection is valid")
            .project_encoded_block(&block.block, true)
    }

    /// The block that `request` names, as `T`, plus its full-block handle when fetched from the
    /// node above the visible tip.
    ///
    /// A height above the visible tip comes from the node, as lightwalletd serves a block that
    /// is not in its cache. A stale head source does not stop this: the block comes from the
    /// best chain of the node, not from the head that the service follows. Every other request,
    /// a hash included, comes from the volatile head or the index.
    async fn block_with_handle<T: StoredBlock + Send + 'static>(
        &self,
        request: proto::BlockId,
    ) -> Result<(T, Option<BlockHandle>), Status> {
        let snapshot = self.snapshot();
        ensure_ready(&snapshot)?;
        match BlockKey::try_from(request)? {
            BlockKey::Height(height)
                if snapshot.visible_tip.is_none_or(|tip| height > tip.height) =>
            {
                let (record, handle) = node_record(self.backend.as_ref(), height).await?;
                Ok((T::from_record(&record), Some(handle)))
            }
            key => Ok((self.indexed_record_as(&snapshot, key).await?, None)),
        }
    }

    /// Answers `GetBlockRange`, or `GetBlockRangeNullifiers` when `nullifiers` is set.
    pub async fn encoded_range(
        &self,
        request: proto::BlockRange,
        nullifiers: bool,
    ) -> Result<RpcStream<EncodedCompactBlock>, Status> {
        let pools = self.range_pools(&request.pool_types, nullifiers)?;
        if pools.transparent || pools.pq_transparent {
            return Ok(Box::pin(
                self.range(request, nullifiers).await?.map(|block| block.map(Into::into)),
            ));
        }
        if !nullifiers && pools.is_all() {
            return self.range_as(request, |record: EncodedBlockRecord| Ok(record.block)).await;
        }
        self.range_as(request, move |record: EncodedBlockRecord| {
            pools.project_encoded_block(&record.block, nullifiers)
        })
        .await
    }

    /// Streams decoded blocks with the requested pool/nullifier projection.
    pub async fn range(
        &self,
        request: proto::BlockRange,
        nullifiers: bool,
    ) -> Result<RpcStream<proto::CompactBlock>, Status> {
        let pools = self.range_pools(&request.pool_types, nullifiers)?;
        let blocks = self
            .range_as(request, move |record: ProtobufBlockRecord| {
                Ok(project_block(record.0, pools, nullifiers))
            })
            .await?;
        if !pools.transparent && !pools.pq_transparent {
            return Ok(blocks);
        }
        let backend = Arc::clone(&self.backend);
        let mut failed = false;
        // Transparent data is deliberately fetched on demand, outside the compact index.
        // Obviously this is extremely slow. Transparent scanning is not a recommended use case.
        Ok(Box::pin(
            blocks
                .then(move |block| {
                    let backend = Arc::clone(&backend);
                    async move {
                        let mut block = block?;
                        let hash = block::Hash(
                            block
                                .hash
                                .as_slice()
                                .try_into()
                                .map_err(|_| Status::internal("invalid compact block hash"))?,
                        );
                        let full = backend
                            .block(hash)
                            .await?
                            .ok_or_else(|| reorganized(block.height as u32))?;
                        add_transparent_txs(
                            &mut block,
                            full.view().transactions(),
                            pools.transparent,
                            pools.pq_transparent,
                        );
                        Ok(block)
                    }
                })
                // A failed fetch does not stop the next fetch. Stop the stream at its first
                // error, as the index stream does.
                .map_while(move |block| {
                    if failed {
                        return None;
                    }
                    failed = block.is_err();
                    Some(block)
                }),
        ))
    }

    fn range_pools(&self, pool_types: &[i32], nullifiers: bool) -> Result<PoolSelection, Status> {
        let pools = if nullifiers {
            PoolSelection::from_nullifier_request(pool_types)?
        } else {
            PoolSelection::from_request(pool_types)?
        };
        if pools.pq_transparent && !self.backend.supports_pq_transparent() {
            return Err(Status::unimplemented(
                "post-quantum transparent pool is not supported by this backend",
            ));
        }
        Ok(pools)
    }

    async fn range_as<T: StoredBlock + Send + 'static, B: Send + 'static>(
        &self,
        request: proto::BlockRange,
        project: impl Fn(T) -> Result<B, Status> + Send + 'static,
    ) -> Result<RpcStream<B>, Status> {
        let (start, end) = range_heights(&request)?;
        let snapshot = self.snapshot();
        ensure_ready(&snapshot)?;
        let visible_tip =
            snapshot.visible_tip.ok_or_else(|| Status::unavailable("compact index is empty"))?;
        if start > visible_tip.height || end > visible_tip.height {
            return Err(Status::out_of_range(format!(
                "range exceeds compact tip {}",
                visible_tip.height
            )));
        }
        if !snapshot.tip_fresh
            && snapshot
                .durable_tip
                .is_none_or(|durable| start > durable.height || end > durable.height)
        {
            return Err(Status::unavailable("canonical head source is stale"));
        }
        let permit = self.work_limit(WorkClass::Ranges).admit().await?;
        let index = Arc::clone(&self.index);
        let ascending = start <= end;
        let durable_tip = snapshot.durable_tip.map(|tip| tip.height);
        let mut cursor = Some(start);
        // Bound active streams so large ranges do not all compete for throughput.
        // The permit lasts until the response stream is dropped, including transport
        // backpressure. Each stream buffers one chunk; its LMDB transaction ends
        // with its index snapshot, before yielding to the transport.
        let mut records = Vec::<T>::new().into_iter();
        // (hash, previous_hash) of the last record sent; every chunk must chain onto it.
        let mut last: Option<(block::Hash, block::Hash)> = None;
        Ok(Box::pin(tokio_stream::iter(std::iter::from_fn(move || {
            loop {
                let _ = &permit;
                if let Some(record) = records.next() {
                    last = Some((record.hash(), record.previous_hash()));
                    let block = project(record);
                    if block.is_err() {
                        records = Vec::new().into_iter();
                        cursor = None;
                    }
                    return Some(block);
                }
                let height = cursor?;
                let mut chunk_end = if ascending {
                    height.saturating_add(63).min(end)
                } else {
                    height.saturating_sub(63).max(end)
                };
                let durable = durable_tip.is_some_and(|tip| height <= tip);
                if let Some(tip) = durable_tip {
                    if ascending && durable {
                        chunk_end = chunk_end.min(tip);
                    } else if !ascending && !durable {
                        chunk_end = chunk_end.max(tip.saturating_add(1));
                    }
                }
                let mut chunk = Vec::with_capacity(64);
                let result = if durable {
                    index.latest().and_then(|index_snapshot| {
                        index_snapshot.read_blocks(height, chunk_end, |record| {
                            chunk.push(record);
                            true
                        })
                    })
                } else {
                    (0..=height.abs_diff(chunk_end)).try_for_each(|offset| {
                        let height = if ascending { height + offset } else { height - offset };
                        chunk.push(T::from_record(
                            snapshot.volatile(height).ok_or(IndexError::Coverage { height })?,
                        ));
                        Ok(())
                    })
                };
                if let Err(error) = result {
                    cursor = None;
                    return Some(Err(match error {
                        // Validation saw this height; if the index no longer has it, the chain shrank.
                        IndexError::Coverage { height } if durable => reorganized(height),
                        other => Status::from(other),
                    }));
                }
                if let Some((last_hash, last_previous)) = last
                    && let Some(first) = chunk.first()
                {
                    let continuous = if ascending {
                        first.previous_hash() == last_hash
                    } else {
                        last_previous == first.hash()
                    };
                    if !continuous {
                        cursor = None;
                        return Some(Err(reorganized(first.height())));
                    }
                }
                cursor = (chunk_end != end)
                    .then(|| if ascending { chunk_end + 1 } else { chunk_end - 1 });
                records = chunk.into_iter();
            }
        }))))
    }
}

fn range_heights(request: &proto::BlockRange) -> Result<(u32, u32), Status> {
    let endpoint = |name, endpoint: &Option<proto::BlockId>| {
        let endpoint = endpoint
            .as_ref()
            .ok_or_else(|| Status::invalid_argument(format!("range.{name} is required")))?;
        if !endpoint.hash.is_empty() {
            return Err(Status::invalid_argument("range endpoints must be heights"));
        }
        u32::try_from(endpoint.height)
            .map_err(|_| Status::invalid_argument("range height exceeds u32"))
    };
    Ok((endpoint("start", &request.start)?, endpoint("end", &request.end)?))
}

#[cfg(test)]
mod tests;
