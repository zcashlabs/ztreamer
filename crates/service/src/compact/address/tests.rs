use std::{collections::HashSet, ops::RangeInclusive, sync::Arc};

use sapling_crypto::Node as SaplingNode;
use tokio::sync::watch;
use tokio_stream::StreamExt as _;
use tonic::Request;
use zakura_chain::{
    amount::{Amount, NonNegative},
    block, ironwood, orchard,
    parameters::Network,
    serialization::ZcashDeserialize as _,
    subtree::NoteCommitmentSubtreeIndex,
    transaction::{self, Transaction, UnminedTx},
    transparent,
};
use zakura_test::vectors::BLOCK_MAINNET_949496_BYTES;
use ztreamer_backend::{
    AddressUtxo, AddressUtxoOutput, BackendError, BlockHandle, MinedHeight, MinedTransaction,
    PqLock, StandardFee, StateBackend, Submission, Subtrees, TransparentAddress, TreeState,
};
use ztreamer_index::index::Index;
use ztreamer_protocol::{proto, wire::compact_tx_streamer_server::CompactTxStreamer as _};
use ztreamer_sync::head::ServingSnapshot;

use crate::{CompactService, test_utils::EmptyChain};

const LEGACY_MAINNET_ADDRESS: &str = "t1Hsc1LR8yKnbbe3twRp88p6vFfC5t7DLbs";

fn sample_pq_lock() -> PqLock {
    PqLock::new(0, 1, std::array::from_fn(|i| (i as u8).wrapping_mul(11).wrapping_add(5))).unwrap()
}

fn sample_pq_address(network: &Network) -> TransparentAddress {
    TransparentAddress::pq(network, sample_pq_lock())
}

#[derive(Clone)]
struct PqMockBackend {
    pq_enabled: bool,
    utxos: Vec<AddressUtxo>,
    pq_tx: Option<Arc<Transaction>>,
}

#[tonic::async_trait]
impl StateBackend for PqMockBackend {
    fn network(&self) -> Network {
        Network::Mainnet
    }

    fn supports_pq_transparent(&self) -> bool {
        self.pq_enabled
    }

    async fn tip_height(&self) -> Result<Option<block::Height>, BackendError> {
        Ok(Some(block::Height(100)))
    }

    async fn block(&self, hash: block::Hash) -> Result<Option<BlockHandle>, BackendError> {
        EmptyChain.block(hash).await
    }

    async fn block_at_height(
        &self,
        height: block::Height,
    ) -> Result<Option<BlockHandle>, BackendError> {
        EmptyChain.block_at_height(height).await
    }

    async fn transaction(
        &self,
        hash: transaction::Hash,
    ) -> Result<Option<MinedTransaction>, BackendError> {
        Ok(self.pq_tx.as_ref().filter(|tx| tx.hash() == hash).map(|tx| MinedTransaction {
            transaction: Arc::clone(tx).into(),
            height: MinedHeight::BestChain(block::Height(50)),
        }))
    }

    async fn tree_state(&self, hash: block::Hash) -> Result<TreeState, BackendError> {
        EmptyChain.tree_state(hash).await
    }

    async fn sapling_subtrees(
        &self,
        start: NoteCommitmentSubtreeIndex,
        limit: Option<NoteCommitmentSubtreeIndex>,
    ) -> Result<Subtrees<SaplingNode>, BackendError> {
        EmptyChain.sapling_subtrees(start, limit).await
    }

    async fn orchard_subtrees(
        &self,
        start: NoteCommitmentSubtreeIndex,
        limit: Option<NoteCommitmentSubtreeIndex>,
    ) -> Result<Subtrees<orchard::tree::Node>, BackendError> {
        EmptyChain.orchard_subtrees(start, limit).await
    }

    async fn ironwood_subtrees(
        &self,
        start: NoteCommitmentSubtreeIndex,
        limit: Option<NoteCommitmentSubtreeIndex>,
    ) -> Result<Subtrees<ironwood::tree::Node>, BackendError> {
        EmptyChain.ironwood_subtrees(start, limit).await
    }

    async fn address_transaction_ids(
        &self,
        address: TransparentAddress,
        _heights: RangeInclusive<block::Height>,
    ) -> Result<Vec<transaction::Hash>, BackendError> {
        if address.is_pq() {
            Ok(self.pq_tx.iter().map(|tx| tx.hash()).collect())
        } else {
            Ok(Vec::new())
        }
    }

    async fn address_balance(
        &self,
        addresses: HashSet<TransparentAddress>,
    ) -> Result<Amount<NonNegative>, BackendError> {
        let total: u64 = self
            .utxos
            .iter()
            .filter(|utxo| addresses.contains(&utxo.address))
            .map(|utxo| u64::from(utxo.output.value()))
            .sum();
        Ok(Amount::try_from(total).unwrap())
    }

    async fn address_utxos(
        &self,
        addresses: HashSet<TransparentAddress>,
    ) -> Result<Vec<AddressUtxo>, BackendError> {
        Ok(self.utxos.iter().filter(|utxo| addresses.contains(&utxo.address)).cloned().collect())
    }

    async fn mempool_transactions(&self) -> Result<Vec<UnminedTx>, BackendError> {
        EmptyChain.mempool_transactions().await
    }

    async fn submit_transaction(
        &self,
        transaction: Transaction,
    ) -> Result<Submission, BackendError> {
        EmptyChain.submit_transaction(transaction).await
    }

    async fn standard_fee(&self) -> Result<StandardFee, BackendError> {
        EmptyChain.standard_fee().await
    }
}

fn service_with_backend(backend: PqMockBackend) -> (CompactService, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let index =
        Arc::new(Index::open(dir.path(), 10 << 20, "Mainnet", block::Hash([9; 32])).unwrap());
    let state = index.state().unwrap();
    let (tx, rx) = watch::channel(ServingSnapshot::from(state));
    tx.send_modify(|snapshot| snapshot.tip_fresh = true);
    let service = CompactService::with_backend(index, rx, "main", backend);
    (service, dir)
}

fn block_filter(address: String) -> proto::TransparentAddressBlockFilter {
    proto::TransparentAddressBlockFilter {
        address,
        range: Some(proto::BlockRange {
            start: Some(proto::BlockId { height: 1, hash: Vec::new() }),
            end: Some(proto::BlockId { height: 100, hash: Vec::new() }),
            pool_types: Vec::new(),
        }),
    }
}

#[tokio::test]
async fn pq_utxos_balance_and_transactions_work_end_to_end() {
    let block = block::Block::zcash_deserialize(BLOCK_MAINNET_949496_BYTES.as_slice()).unwrap();
    let sample_tx = Arc::clone(&block.transactions[0]);
    let legacy_addr = TransparentAddress::parse(LEGACY_MAINNET_ADDRESS, &Network::Mainnet).unwrap();
    let pq_lock = sample_pq_lock();
    let pq_addr = TransparentAddress::pq(&Network::Mainnet, pq_lock);
    let pq_str = pq_addr.to_string();
    let txid = transaction::Hash([0x5a; 32]);
    let backend = PqMockBackend {
        pq_enabled: true,
        pq_tx: Some(sample_tx),
        utxos: vec![
            AddressUtxo {
                address: legacy_addr,
                outpoint: transparent::OutPoint { hash: txid, index: 0 },
                output: AddressUtxoOutput::Legacy(transparent::Output {
                    value: Amount::try_from(25_000u64).unwrap(),
                    lock_script: transparent::Script::new(&[0x76, 0xa9]),
                }),
                height: block::Height(50),
            },
            AddressUtxo {
                address: pq_addr,
                outpoint: transparent::OutPoint { hash: txid, index: i32::MAX as u32 },
                output: AddressUtxoOutput::Pq {
                    value: Amount::try_from(100_000u64).unwrap(),
                    lock: pq_lock,
                },
                height: block::Height(50),
            },
        ],
    };
    let (service, _dir) = service_with_backend(backend);

    assert!(service.lightd_info().pq_transparent_support);

    // Unary UTXO RPC with mixed legacy and PQ addresses.
    let arg = proto::GetAddressUtxosArg {
        addresses: vec![LEGACY_MAINNET_ADDRESS.into(), pq_str.clone()],
        start_height: 0,
        max_entries: 0,
    };
    let replies = service.get_address_utxos(Request::new(arg.clone())).await.unwrap().into_inner();
    assert_eq!(replies.address_utxos.len(), 2);

    assert_eq!(replies.address_utxos[0].address, LEGACY_MAINNET_ADDRESS);
    assert_eq!(replies.address_utxos[0].index, 0);
    assert_eq!(replies.address_utxos[0].script, vec![0x76, 0xa9]);
    assert_eq!(replies.address_utxos[0].value_zat, 25_000);
    assert!(replies.address_utxos[0].pq.is_none());

    assert_eq!(replies.address_utxos[1].address, pq_str);
    assert_eq!(replies.address_utxos[1].index, i32::MAX);
    assert!(replies.address_utxos[1].script.is_empty());
    assert_eq!(replies.address_utxos[1].value_zat, 100_000);
    assert_eq!(
        replies.address_utxos[1].pq,
        Some(proto::PqOutputData { format: 0, scheme: 1, commitment: pq_lock.commitment.to_vec() })
    );

    // Streaming UTXO RPC matches unary replies.
    let mut utxo_stream =
        service.get_address_utxos_stream(Request::new(arg)).await.unwrap().into_inner();
    let mut streamed = Vec::new();
    while let Some(item) = utxo_stream.next().await {
        streamed.push(item.unwrap());
    }
    assert_eq!(streamed, replies.address_utxos);

    // Uppercase and lowercase forms of one PQ address deduplicate in balance queries.
    let balance = service
        .taddress_balance(vec![
            LEGACY_MAINNET_ADDRESS.into(),
            pq_str.clone(),
            pq_str.to_ascii_uppercase(),
        ])
        .await
        .unwrap();
    assert_eq!(balance.value_zat, 125_000);
    assert_eq!(
        service.parse_address(&pq_str).unwrap(),
        service.parse_address(&pq_str.to_ascii_uppercase()).unwrap()
    );

    // Both history RPC names (`GetTaddressTransactions` and deprecated `GetTaddressTxids`).
    for mut stream in [
        service
            .get_taddress_transactions(Request::new(block_filter(pq_str.clone())))
            .await
            .unwrap()
            .into_inner(),
        service.get_taddress_txids(Request::new(block_filter(pq_str))).await.unwrap().into_inner(),
    ] {
        let raw = stream.next().await.unwrap().unwrap();
        assert_eq!(raw.height, 50);
        assert!(!raw.data.is_empty());
        assert!(stream.next().await.is_none());
    }
}

#[tokio::test]
async fn pq_addresses_return_unimplemented_across_all_address_rpcs_without_backend_support() {
    let pq_str = sample_pq_address(&Network::Mainnet).to_string();
    let (service, _dir) =
        service_with_backend(PqMockBackend { pq_enabled: false, utxos: Vec::new(), pq_tx: None });
    assert!(!service.lightd_info().pq_transparent_support);

    let arg = proto::GetAddressUtxosArg {
        addresses: vec![pq_str.clone()],
        start_height: 0,
        max_entries: 0,
    };
    assert_eq!(
        service.get_address_utxos(Request::new(arg.clone())).await.unwrap_err().code(),
        tonic::Code::Unimplemented
    );
    assert_eq!(
        service.get_address_utxos_stream(Request::new(arg)).await.err().unwrap().code(),
        tonic::Code::Unimplemented
    );
    assert_eq!(
        service
            .get_taddress_balance(Request::new(proto::AddressList {
                addresses: vec![pq_str.clone()],
            }))
            .await
            .unwrap_err()
            .code(),
        tonic::Code::Unimplemented
    );
    assert_eq!(
        service
            .get_taddress_transactions(Request::new(block_filter(pq_str.clone())))
            .await
            .err()
            .unwrap()
            .code(),
        tonic::Code::Unimplemented
    );
    assert_eq!(
        service.get_taddress_txids(Request::new(block_filter(pq_str))).await.err().unwrap().code(),
        tonic::Code::Unimplemented
    );
}

#[tokio::test]
async fn malformed_wrong_network_and_out_of_range_pq_utxos_return_expected_status() {
    let pq_lock = sample_pq_lock();
    let pq_addr = TransparentAddress::pq(&Network::Mainnet, pq_lock);
    let pq_test = sample_pq_address(&Network::new_default_testnet()).to_string();
    let (service, _dir) = service_with_backend(PqMockBackend {
        pq_enabled: true,
        pq_tx: None,
        utxos: vec![AddressUtxo {
            address: pq_addr,
            outpoint: transparent::OutPoint {
                hash: transaction::Hash([0x99; 32]),
                index: i32::MAX as u32 + 1,
            },
            output: AddressUtxoOutput::Pq {
                value: Amount::try_from(1_000u64).unwrap(),
                lock: pq_lock,
            },
            height: block::Height(50),
        }],
    });

    // Wrong-network, malformed, and retired `tpq1...` PQ addresses fail with InvalidArgument.
    assert_eq!(service.parse_address(&pq_test).unwrap_err().code(), tonic::Code::InvalidArgument);
    assert_eq!(
        service.parse_address("tu1qqqqqqqq").unwrap_err().code(),
        tonic::Code::InvalidArgument
    );
    assert_eq!(
        service
            .parse_address("tpq1qpqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqcu3qd")
            .unwrap_err()
            .code(),
        tonic::Code::InvalidArgument
    );

    // Output index above i32::MAX fails with OutOfRange.
    let err = service
        .address_utxos(proto::GetAddressUtxosArg {
            addresses: vec![pq_addr.to_string()],
            start_height: 0,
            max_entries: 0,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), tonic::Code::OutOfRange);
}
