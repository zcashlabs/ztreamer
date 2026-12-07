//! Property-based conformance tests for `ztreamer-service` (`cap-1..7`, `compact-1..9`,
//! `utxo-1..7`, `hist-9`, `mempool-3`, `priv-3`, `reorg-5`), with negative controls and strict gap
//! reproducers.

use std::{collections::HashSet, env, ops::RangeInclusive, sync::Arc};

use proptest::{
    collection::vec,
    prop_assert_eq, prop_oneof, proptest,
    strategy::{Just, Strategy},
    test_runner::Config as ProptestConfig,
};
use prost::Message as _;
use sapling_crypto::Node as SaplingNode;
use tokio::runtime::Runtime;
use tokio_stream::StreamExt as _;
use tonic::Request;
use zakura_chain::{
    amount::{Amount, NonNegative},
    block, ironwood, orchard,
    parameters::{Network, NetworkUpgrade},
    sapling,
    serialization::ZcashDeserialize as _,
    subtree::NoteCommitmentSubtreeIndex,
    transaction::{self, Transaction, UnminedTx, v7::V7Fields},
    transparent,
};
use zakura_test::vectors::{
    BLOCK_MAINNET_1_BYTES, BLOCK_MAINNET_949496_BYTES, BLOCK_MAINNET_1687121_BYTES,
};
use ztreamer_backend::{
    AddressUtxo, AddressUtxoOutput, BackendError, BlockHandle, MinedHeight, MinedTransaction,
    PqLock, StandardFee, StateBackend, Submission, Subtrees, TransparentAddress, TreeState,
};
use ztreamer_chain::test_utils::{capture_spans, mixed_records, record};
use ztreamer_protocol::{proto, wire::compact_tx_streamer_server::CompactTxStreamer as _};
use ztreamer_service::test_utils::{EmptyChain, EphemeralService, LocalServer, range};

const DEFAULT_SERVICE_CASES: u32 = 24;
const LEGACY_MAINNET_ADDRESS: &str = "t1Hsc1LR8yKnbbe3twRp88p6vFfC5t7DLbs";

fn proptest_cases(default_cases: u32) -> u32 {
    env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(default_cases)
}

#[derive(Clone)]
struct PqMockBackend {
    network: Network,
    pq_enabled: bool,
    tip: u32,
    utxos: Vec<AddressUtxo>,
    blocks: Vec<Arc<block::Block>>,
    tree_state: TreeState,
    txs: Vec<(transaction::Hash, MinedHeight, Arc<Transaction>)>,
    mempool: Vec<UnminedTx>,
}

impl Default for PqMockBackend {
    fn default() -> Self {
        Self {
            network: Network::Mainnet,
            pq_enabled: true,
            tip: 100,
            utxos: Vec::new(),
            blocks: Vec::new(),
            tree_state: TreeState::default(),
            txs: Vec::new(),
            mempool: Vec::new(),
        }
    }
}

#[tonic::async_trait]
impl StateBackend for PqMockBackend {
    fn network(&self) -> Network {
        self.network.clone()
    }

    fn supports_pq_transparent(&self) -> bool {
        self.pq_enabled
    }

    async fn tip_height(&self) -> Result<Option<block::Height>, BackendError> {
        Ok(Some(block::Height(self.tip)))
    }

    async fn block(&self, hash: block::Hash) -> Result<Option<BlockHandle>, BackendError> {
        Ok(self.blocks.iter().find(|b| b.hash() == hash).cloned().map(BlockHandle::from))
    }

    async fn block_at_height(
        &self,
        height: block::Height,
    ) -> Result<Option<BlockHandle>, BackendError> {
        if height == block::Height(self.tip)
            && let Some(block) = self.blocks.first()
        {
            return Ok(Some(BlockHandle::from(Arc::clone(block))));
        }
        EmptyChain.block_at_height(height).await
    }

    async fn transaction(
        &self,
        hash: transaction::Hash,
    ) -> Result<Option<MinedTransaction>, BackendError> {
        Ok(self.txs.iter().find(|(id, _, _)| *id == hash).map(|(_, height, tx)| MinedTransaction {
            transaction: Arc::clone(tx).into(),
            height: *height,
        }))
    }

    async fn tree_state(&self, _hash: block::Hash) -> Result<TreeState, BackendError> {
        Ok(self.tree_state.clone())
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
        _address: TransparentAddress,
        _heights: RangeInclusive<block::Height>,
    ) -> Result<Vec<transaction::Hash>, BackendError> {
        Ok(self.txs.iter().map(|(id, _, _)| *id).collect())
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
        Ok(self.mempool.clone())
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

#[derive(Clone, Debug)]
struct GeneratedCoin {
    is_pq: bool,
    commitment: [u8; 32],
    legacy_count: u32,
    pq_pos: u32,
    value: u64,
    height: u32,
}

fn arb_coins() -> impl Strategy<Value = Vec<GeneratedCoin>> {
    vec(
        (
            proptest::bool::ANY,
            proptest::array::uniform32(proptest::num::u8::ANY),
            0u32..=5,
            0u32..=3,
            1u64..=100_000,
            1u32..=50,
        )
            .prop_map(|(is_pq, commitment, legacy_count, pq_pos, value, height)| {
                GeneratedCoin { is_pq, commitment, legacy_count, pq_pos, value, height }
            }),
        1..=6,
    )
}

fn verify_mixed_utxos_and_balances(
    coins: &[GeneratedCoin],
    start_height: u32,
    max_entries: u32,
    inject_zero_based_pq_index: bool,
) {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let network = Network::Mainnet;
        let legacy_addr = TransparentAddress::parse(LEGACY_MAINNET_ADDRESS, &network).unwrap();
        let mut query_addrs = HashSet::from([LEGACY_MAINNET_ADDRESS.to_owned()]);
        let mut utxos = Vec::new();
        for (i, c) in coins.iter().enumerate() {
            let mut txid = [0u8; 32];
            txid[0] = i as u8 + 1;
            let (address, index, output) = if c.is_pq {
                let lock = PqLock::new(0, 1, c.commitment).unwrap();
                let addr = TransparentAddress::pq(&network, lock);
                query_addrs.insert(addr.to_string());
                query_addrs.insert(addr.to_string().to_ascii_uppercase());
                let idx =
                    if inject_zero_based_pq_index { c.pq_pos } else { c.legacy_count + c.pq_pos };
                (
                    addr,
                    idx,
                    AddressUtxoOutput::Pq { value: Amount::try_from(c.value).unwrap(), lock },
                )
            } else {
                (
                    legacy_addr,
                    c.pq_pos,
                    AddressUtxoOutput::Legacy(transparent::Output {
                        value: Amount::try_from(c.value).unwrap(),
                        lock_script: transparent::Script::new(&[0x51]),
                    }),
                )
            };
            utxos.push(AddressUtxo {
                address,
                outpoint: transparent::OutPoint { hash: transaction::Hash(txid), index },
                output,
                height: block::Height(c.height),
            });
        }
        let mut pairs: Vec<(&GeneratedCoin, AddressUtxo)> = coins.iter().zip(utxos).collect();
        pairs.sort_by_key(|(_, u)| u.height.0);
        let sorted: Vec<AddressUtxo> = pairs.iter().map(|(_, u)| u.clone()).collect();
        let expected_total: u64 = sorted.iter().map(|u| u64::from(u.output.value())).sum();

        let backend = PqMockBackend { utxos: sorted, ..PqMockBackend::default() };
        let ctx = EphemeralService::with_backend(&[], None, backend).await;
        let addrs: Vec<String> = query_addrs.into_iter().collect();

        // Balance equality (`utxo-2`, `utxo-7`, `utxo-5` alias deduplication).
        let bal = ctx
            .service
            .get_taddress_balance(Request::new(proto::AddressList { addresses: addrs.clone() }))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(bal.value_zat, expected_total as i64);

        // Streamed vs unary UTXOs (`utxo-1`, `utxo-3`, `utxo-4`, `utxo-5`).
        let arg = proto::GetAddressUtxosArg {
            addresses: addrs,
            start_height: u64::from(start_height),
            max_entries,
        };
        let unary = ctx
            .service
            .get_address_utxos(Request::new(arg.clone()))
            .await
            .unwrap()
            .into_inner()
            .address_utxos;
        let mut stream =
            ctx.service.get_address_utxos_stream(Request::new(arg)).await.unwrap().into_inner();
        let mut streamed = Vec::new();
        while let Some(item) = stream.next().await {
            streamed.push(item.unwrap());
        }
        assert_eq!(unary, streamed);

        let expected_filtered: Vec<_> = pairs
            .iter()
            .filter(|(_, u)| u.height.0 >= start_height)
            .take(if max_entries == 0 { usize::MAX } else { max_entries as usize })
            .collect();
        assert_eq!(unary.len(), expected_filtered.len());
        for (reply, (c, expected)) in unary.iter().zip(expected_filtered) {
            assert_eq!(reply.address, expected.address.to_string());
            assert_eq!(reply.value_zat, i64::try_from(c.value).unwrap());
            if c.is_pq {
                assert!(reply.script.is_empty());
                assert_eq!(reply.index, (c.legacy_count + c.pq_pos) as i32);
                assert_eq!(
                    reply.pq,
                    Some(proto::PqOutputData {
                        format: 0,
                        scheme: 1,
                        commitment: c.commitment.to_vec(),
                    })
                );
            } else {
                assert!(!reply.script.is_empty());
                assert!(reply.pq.is_none());
            }
        }
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(proptest_cases(DEFAULT_SERVICE_CASES)))]

    /// `cap-4`, `cap-6`, `cap-7`: unknown/invalid pool types return `InvalidArgument`; without PQ
    /// support, valid own-network PQ addresses fail with `Unimplemented` while malformed/wrong-net
    /// inputs fail with `InvalidArgument` (and mixed `[valid_pq, malformed]` prefers `InvalidArgument`).
    #[test]
    fn cap_pool_type_and_pq_precedence_gating(
        commitment in proptest::array::uniform32(proptest::num::u8::ANY),
        bad_pool in prop_oneof![Just(0i32), Just(6i32), Just(99i32), -5i32..=-1],
    ) {
        let rt = Runtime::new().unwrap();
        rt.block_on(async {
            let records = [record(0, Vec::new()), record(1, Vec::new())];
            let ctx = EphemeralService::with_backend(
                &records,
                Some(1),
                PqMockBackend { pq_enabled: false, ..PqMockBackend::default() },
            )
            .await;

            let mut req = range(0, 1);
            req.pool_types = vec![bad_pool];
            let err = ctx.service.get_block_range(Request::new(req)).await.err().unwrap();
            prop_assert_eq!(err.code(), tonic::Code::InvalidArgument);

            let mem_err = ctx
                .service
                .get_mempool_tx(Request::new(proto::GetMempoolTxRequest {
                    exclude_txid_suffixes: Vec::new(),
                    pool_types: vec![bad_pool],
                }))
                .await
                .err()
                .unwrap();
            prop_assert_eq!(mem_err.code(), tonic::Code::InvalidArgument);

            let mut pq_req = range(0, 1);
            pq_req.pool_types = vec![proto::PoolType::PqTransparent as i32];
            let pq_err = ctx.service.get_block_range(Request::new(pq_req)).await.err().unwrap();
            prop_assert_eq!(pq_err.code(), tonic::Code::Unimplemented);

            let pq_mem_err = ctx
                .service
                .get_mempool_tx(Request::new(proto::GetMempoolTxRequest {
                    exclude_txid_suffixes: Vec::new(),
                    pool_types: vec![proto::PoolType::PqTransparent as i32],
                }))
                .await
                .err()
                .unwrap();
            prop_assert_eq!(pq_mem_err.code(), tonic::Code::Unimplemented);

            let valid_pq = TransparentAddress::pq(
                &Network::Mainnet,
                PqLock::new(0, 1, commitment).unwrap(),
            )
            .to_string();
            let wrong_net = TransparentAddress::pq(
                &Network::new_default_testnet(),
                PqLock::new(0, 1, commitment).unwrap(),
            )
            .to_string();

            // `[taddr, valid_pq]` -> Unimplemented; prefix wrong-net/invalid -> InvalidArgument.
            let err_unimpl = ctx
                .service
                .get_address_utxos(Request::new(proto::GetAddressUtxosArg {
                    addresses: vec![LEGACY_MAINNET_ADDRESS.into(), valid_pq.clone()],
                    start_height: 0,
                    max_entries: 0,
                }))
                .await
                .unwrap_err();
            prop_assert_eq!(err_unimpl.code(), tonic::Code::Unimplemented);

            for bad_addrs in [vec![wrong_net.clone()], vec![wrong_net, valid_pq], vec!["tu1invalid".to_owned()]] {
                let err_invalid = ctx
                    .service
                    .get_address_utxos(Request::new(proto::GetAddressUtxosArg {
                        addresses: bad_addrs,
                        start_height: 0,
                        max_entries: 0,
                    }))
                    .await
                    .unwrap_err();
                prop_assert_eq!(err_invalid.code(), tonic::Code::InvalidArgument);
            }
            Ok(())
        })?;
    }

    /// `utxo-1..5`, `utxo-7`: mixed legacy + PQ UTXOs, `n + j` outpoint indices, stream/unary
    /// equivalence, pagination, uppercase alias deduplication, and balance summation.
    #[test]
    fn utxo_mixed_legacy_pq_stream_pagination_and_balance(
        coins in arb_coins(),
        start_height in 0u32..=30,
        max_entries in 0u32..=5,
    ) {
        verify_mixed_utxos_and_balances(&coins, start_height, max_entries, false);
    }

    /// `compact-6`, `compact-9`: ascending and descending `GetBlockRange` streams preserve hash
    /// linkage (and ascending from genesis height 0 preserves parity), and `EncodedCompactBlock`
    /// wire bytes decode identically to `CompactBlock`.
    #[test]
    fn compact_range_order_linkage_and_wire_parity(
        start in 1u32..=12,
        end in 1u32..=12,
        pools in prop_oneof![
            Just(Vec::<i32>::new()),
            Just(vec![proto::PoolType::Sapling as i32]),
            Just(vec![proto::PoolType::Orchard as i32]),
        ],
    ) {
        let rt = Runtime::new().unwrap();
        rt.block_on(async {
            let records = mixed_records(15);
            let ctx = EphemeralService::with_backend(&records, Some(14), EmptyChain).await;
            for (s, e) in [(0, end), (start, end)] {
                let req = proto::BlockRange {
                    start: Some(proto::BlockId { height: u64::from(s), hash: Vec::new() }),
                    end: Some(proto::BlockId { height: u64::from(e), hash: Vec::new() }),
                    pool_types: pools.clone(),
                };
                let decoded_stream = ctx.service.range(req.clone(), false).await.unwrap();
                let encoded_stream =
                    ctx.service.get_block_range(Request::new(req)).await.unwrap().into_inner();
                let decoded: Vec<_> = decoded_stream.map(Result::unwrap).collect().await;
                let encoded: Vec<_> = encoded_stream.map(Result::unwrap).collect().await;
                prop_assert_eq!(decoded.len(), encoded.len());
                prop_assert_eq!(decoded.len(), (s.abs_diff(e) + 1) as usize);

                for (i, (dec, enc)) in decoded.iter().zip(&encoded).enumerate() {
                    let redecoded = enc.clone().into_decoded().unwrap();
                    prop_assert_eq!(dec, &redecoded);
                    let enc_bytes = enc.to_bytes();
                    let dec_bytes = dec.encode_to_vec();
                    prop_assert_eq!(enc_bytes.as_ref(), dec_bytes.as_slice());
                    let expected_height = if s <= e { s + i as u32 } else { s - i as u32 };
                    prop_assert_eq!(dec.height, u64::from(expected_height));
                }
                for win in decoded.windows(2) {
                    if s <= e {
                        prop_assert_eq!(&win[1].prev_hash, &win[0].hash);
                    } else {
                        prop_assert_eq!(&win[0].prev_hash, &win[1].hash);
                    }
                }
            }
            Ok(())
        })?;
    }
}

#[test]
fn priv_3_pq_rpc_spans_do_not_leak_addresses_or_commitments() {
    let rt = Runtime::new().unwrap();
    let commitment = [0xab; 32];
    let lock = PqLock::new(0, 1, commitment).unwrap();
    let pq_addr = TransparentAddress::pq(&Network::Mainnet, lock);
    let pq_str = pq_addr.to_string();
    let commitment_hex = "abababababababababababababababababababababababababababababababab";

    let ((), lines) = capture_spans(|| {
        rt.block_on(async {
            let backend = PqMockBackend {
                utxos: vec![AddressUtxo {
                    address: pq_addr,
                    outpoint: transparent::OutPoint { hash: transaction::Hash([1; 32]), index: 2 },
                    output: AddressUtxoOutput::Pq {
                        value: Amount::try_from(42_000u64).unwrap(),
                        lock,
                    },
                    height: block::Height(10),
                }],
                ..PqMockBackend::default()
            };
            let ctx = EphemeralService::with_backend(&[], None, backend).await;
            let server = LocalServer::serve(ctx.service.clone()).await;
            let mut client = ztreamer_service::test_utils::Client::connect(server.endpoint.clone())
                .await
                .unwrap();
            let _ = client
                .get_address_utxos(proto::GetAddressUtxosArg {
                    addresses: vec![pq_str.clone()],
                    start_height: 0,
                    max_entries: 0,
                })
                .await
                .unwrap();
            let _ = client
                .get_taddress_balance(proto::AddressList { addresses: vec![pq_str.clone()] })
                .await
                .unwrap();
            let _ = client
                .get_taddress_transactions(proto::TransparentAddressBlockFilter {
                    address: pq_str.clone(),
                    range: Some(range(1, 20)),
                })
                .await
                .unwrap();
            server.stop().await;
        });
    });

    for line in &lines {
        let serialized = line.to_string();
        assert!(!serialized.contains(&pq_str), "PQ address leaked in span: {serialized}");
        assert!(!serialized.contains(commitment_hex), "commitment leaked in span: {serialized}");
    }
}

#[test]
#[should_panic]
fn negative_control_service_catches_zero_based_pq_index() {
    let coins = vec![GeneratedCoin {
        is_pq: true,
        commitment: [0x11; 32],
        legacy_count: 2,
        pq_pos: 0,
        value: 5_000,
        height: 5,
    }];
    verify_mixed_utxos_and_balances(&coins, 0, 0, true);
}

#[test]
fn cap_1_lightd_info_version_reflects_pq_support() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let ctx = EphemeralService::with_backend(&[], None, PqMockBackend::default()).await;
        let info =
            ctx.service.get_lightd_info(Request::new(proto::Empty {})).await.unwrap().into_inner();
        assert!(info.pq_transparent_support);
        assert_ne!(info.lightwallet_protocol_version, "v0.6.0");
        assert_eq!(info.lightwallet_protocol_version, "v0.7.0-pq.0");
    });
}

#[test]
fn cap_2_get_block_range_and_mempool_gate_pq_transparent_when_unsupported() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let records = [record(0, Vec::new()), record(1, Vec::new())];
        let ctx = EphemeralService::with_backend(
            &records,
            Some(1),
            PqMockBackend { pq_enabled: false, ..PqMockBackend::default() },
        )
        .await;

        let mut pq_range = range(0, 1);
        pq_range.pool_types = vec![proto::PoolType::PqTransparent as i32];
        assert_eq!(
            ctx.service.get_block_range(Request::new(pq_range)).await.err().map(|e| e.code()),
            Some(tonic::Code::Unimplemented)
        );

        let mut invalid_and_pq = range(0, 1);
        invalid_and_pq.pool_types = vec![proto::PoolType::PqTransparent as i32, 99];
        assert_eq!(
            ctx.service.get_block_range(Request::new(invalid_and_pq)).await.err().map(|e| e.code()),
            Some(tonic::Code::InvalidArgument)
        );

        assert_eq!(
            ctx.service
                .get_mempool_tx(Request::new(proto::GetMempoolTxRequest {
                    exclude_txid_suffixes: Vec::new(),
                    pool_types: vec![proto::PoolType::PqTransparent as i32],
                }))
                .await
                .err()
                .map(|e| e.code()),
            Some(tonic::Code::Unimplemented)
        );
    });
}

#[test]
fn cap_3_nullifiers_ignores_pq_transparent() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let records = [record(0, Vec::new()), record(1, Vec::new())];
        // Even with EmptyChain (supports_pq_transparent() == false), nullifiers MUST ignore
        // PoolType::PQ_TRANSPARENT (= 5) per service.proto.
        let ctx = EphemeralService::with_backend(&records, Some(1), EmptyChain).await;
        let mut req = range(0, 1);
        req.pool_types = vec![proto::PoolType::PqTransparent as i32];
        let stream =
            ctx.service.get_block_range_nullifiers(Request::new(req)).await.unwrap().into_inner();
        let got: Vec<_> = stream.map(Result::unwrap).collect().await;
        assert_eq!(got.len(), 2);
    });
}

#[test]
fn compact_1_get_block_includes_transparent_outputs() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let mut block = block::Block::zcash_deserialize(BLOCK_MAINNET_1_BYTES.as_slice()).unwrap();
        let shielded =
            block::Block::zcash_deserialize(BLOCK_MAINNET_1687121_BYTES.as_slice()).unwrap();
        Arc::make_mut(&mut block.header).merkle_root = zakura_chain::block::merkle::Root([0; 32]);
        block.transactions.extend(shielded.transactions[1..].iter().cloned());
        let block = Arc::new(block);
        let sapling_leaf = sapling::tree::NoteCommitmentUpdate::from_bytes(&[1; 32]).unwrap();
        let sapling: sapling::tree::NoteCommitmentTree = vec![sapling_leaf; 64].into();
        let orchard: orchard::tree::NoteCommitmentTree =
            vec![orchard::tree::NoteCommitmentUpdate::from(1); 64].into();
        let tree_state = TreeState {
            sapling: Some(Arc::new(sapling)),
            orchard: Some(Arc::new(orchard)),
            ironwood: None,
        };
        let records = [record(0, Vec::new())];
        let ctx = EphemeralService::with_backend(
            &records,
            Some(0),
            PqMockBackend { tip: 1, blocks: vec![block], tree_state, ..PqMockBackend::default() },
        )
        .await;
        let got = ctx
            .service
            .get_block(Request::new(proto::BlockId { height: 1, hash: Vec::new() }))
            .await
            .unwrap()
            .into_inner()
            .into_decoded()
            .unwrap();
        assert!(!got.vtx.is_empty(), "expected shielded transactions in block 1");
        assert!(got.vtx.iter().any(|tx| !tx.vout.is_empty()));
    });
}

#[test]
fn compact_5_pq_only_v7_tx_retained_in_service() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let coinbase_block =
            block::Block::zcash_deserialize(BLOCK_MAINNET_1_BYTES.as_slice()).unwrap();
        let pq_only_tx = Arc::new(Transaction::V7 {
            network_upgrade: NetworkUpgrade::Nu8,
            lock_time: transaction::LockTime::unlocked(),
            expiry_height: block::Height(0),
            inputs: Vec::new(),
            outputs: Vec::new(),
            sapling_shielded_data: None,
            orchard_shielded_data: None,
            ironwood_shielded_data: None,
            v7_fields: Box::new(V7Fields {
                pq_inputs: vec![transparent::PqInput {
                    outpoint: transparent::OutPoint {
                        hash: transaction::Hash([0x21; 32]),
                        index: 3,
                    },
                    sequence: u32::MAX,
                    unlock_script: transparent::Script::new(&[0x01]),
                }],
                pq_outputs: vec![transparent::PqOutput {
                    value: Amount::try_from(75_000_u64).unwrap(),
                    lock: transparent::PqLock {
                        parameters: transparent::PqParameters::Bonsai,
                        commitment: [0x66; 32],
                    },
                }],
                ..V7Fields::default()
            }),
        });
        let mixed_v7_tx = Arc::new(Transaction::V7 {
            network_upgrade: NetworkUpgrade::Nu8,
            lock_time: transaction::LockTime::unlocked(),
            expiry_height: block::Height(0),
            inputs: Vec::new(),
            outputs: vec![
                transparent::Output {
                    value: Amount::try_from(10_u64).unwrap(),
                    lock_script: transparent::Script::new(&[0x51]),
                },
                transparent::Output {
                    value: Amount::try_from(20_u64).unwrap(),
                    lock_script: transparent::Script::new(&[0x52]),
                },
            ],
            sapling_shielded_data: None,
            orchard_shielded_data: None,
            ironwood_shielded_data: None,
            v7_fields: Box::new(V7Fields {
                pq_outputs: vec![transparent::PqOutput {
                    value: Amount::try_from(88_000_u64).unwrap(),
                    lock: transparent::PqLock {
                        parameters: transparent::PqParameters::Bonsai,
                        commitment: [0x77; 32],
                    },
                }],
                ..V7Fields::default()
            }),
        });
        let pq_txid = pq_only_tx.hash();
        let mixed_txid = mixed_v7_tx.hash();

        let mut blk = coinbase_block;
        Arc::make_mut(&mut blk.header).merkle_root = zakura_chain::block::merkle::Root([0; 32]);
        blk.transactions = vec![
            Arc::clone(&blk.transactions[0]),
            Arc::clone(&pq_only_tx),
            Arc::clone(&mixed_v7_tx),
        ];
        let blk = Arc::new(blk);
        let blk_hash = blk.hash();

        let records = [
            ztreamer_chain::codec::CompactBlockRecord {
                height: 0,
                hash: block::Hash([0; 32]),
                previous_hash: block::Hash([0; 32]),
                time: 0,
                transactions: Vec::new(),
                end_tree_sizes: ztreamer_chain::codec::TreeSizes::default(),
            },
            ztreamer_chain::codec::CompactBlockRecord {
                height: 1,
                hash: blk_hash,
                previous_hash: block::Hash([0; 32]),
                time: 1,
                transactions: Vec::new(),
                end_tree_sizes: ztreamer_chain::codec::TreeSizes::default(),
            },
        ];
        let ctx = EphemeralService::with_backend(
            &records,
            Some(1),
            PqMockBackend {
                tip: 1,
                blocks: vec![blk],
                mempool: vec![UnminedTx::from(pq_only_tx)],
                ..PqMockBackend::default()
            },
        )
        .await;

        // `GetBlockRange([PQ_TRANSPARENT])` retains PQ-only v7 tx and omits legacy `vout`.
        let mut range_req = range(1, 1);
        range_req.pool_types = vec![proto::PoolType::PqTransparent as i32];
        let range_blocks: Vec<_> = ctx
            .service
            .get_block_range(Request::new(range_req))
            .await
            .unwrap()
            .into_inner()
            .map(|item| item.unwrap().into_decoded().unwrap())
            .collect()
            .await;
        assert_eq!(range_blocks.len(), 1);
        assert_eq!(range_blocks[0].vtx.len(), 2);
        assert_eq!(range_blocks[0].vtx[0].index, 1);
        assert_eq!(range_blocks[0].vtx[0].txid, pq_txid.0.to_vec());
        assert_eq!(range_blocks[0].vtx[0].pq_vin.len(), 1);
        assert_eq!(range_blocks[0].vtx[0].pq_vin[0].prevout_index, 3);
        assert_eq!(range_blocks[0].vtx[0].pq_vout.len(), 1);
        assert_eq!(range_blocks[0].vtx[0].pq_vout[0].index, 0);
        assert_eq!(range_blocks[0].vtx[0].pq_vout[0].commitment, [0x66; 32]);
        assert!(range_blocks[0].vtx[0].vout.is_empty());

        // Shared outpoint space: 2 legacy outputs precede PQ output -> index == 2.
        assert_eq!(range_blocks[0].vtx[1].index, 2);
        assert_eq!(range_blocks[0].vtx[1].txid, mixed_txid.0.to_vec());
        assert!(range_blocks[0].vtx[1].vout.is_empty());
        assert_eq!(range_blocks[0].vtx[1].pq_vout[0].index, 2);

        // `GetBlockRange([])` and `GetBlockRange([TRANSPARENT])` do NOT expose PQ fields.
        let default_blocks: Vec<_> = ctx
            .service
            .get_block_range(Request::new(range(1, 1)))
            .await
            .unwrap()
            .into_inner()
            .map(|item| item.unwrap().into_decoded().unwrap())
            .collect()
            .await;
        assert!(default_blocks[0].vtx.is_empty());

        // `GetBlock` exposes legacy transparent AND PQ transparent fields.
        let full_block = ctx
            .service
            .get_block(Request::new(proto::BlockId { height: 1, hash: Vec::new() }))
            .await
            .unwrap()
            .into_inner()
            .into_decoded()
            .unwrap();
        assert_eq!(full_block.vtx.len(), 3);
        assert_eq!(full_block.vtx[1].pq_vout[0].index, 0);
        assert_eq!(full_block.vtx[2].vout.len(), 2);
        assert_eq!(full_block.vtx[2].pq_vout[0].index, 2);

        // `GetMempoolTx([PQ_TRANSPARENT])` retains PQ-only v7 mempool tx cleanly.
        let mempool: Vec<_> = ctx
            .service
            .get_mempool_tx(Request::new(proto::GetMempoolTxRequest {
                exclude_txid_suffixes: Vec::new(),
                pool_types: vec![proto::PoolType::PqTransparent as i32],
            }))
            .await
            .unwrap()
            .into_inner()
            .map(Result::unwrap)
            .collect()
            .await;
        assert_eq!(mempool.len(), 1);
        assert_eq!(mempool[0].txid, pq_txid.0.to_vec());
        assert_eq!(mempool[0].pq_vin.len(), 1);
        assert_eq!(mempool[0].pq_vout[0].index, 0);
    });
}

#[test]
fn utxo_6_unary_balance_caps_address_count() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let ctx = EphemeralService::with_backend(&[], None, PqMockBackend::default()).await;
        let addresses = vec![LEGACY_MAINNET_ADDRESS.to_owned(); 1_001];
        let err = ctx
            .service
            .get_taddress_balance(Request::new(proto::AddressList { addresses }))
            .await
            .unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
    });
}

#[test]
fn hist_9_taddress_transactions_rejects_reversed_range_and_out_of_range_height() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let block = block::Block::zcash_deserialize(BLOCK_MAINNET_949496_BYTES.as_slice()).unwrap();
        let tx = Arc::clone(&block.transactions[0]);
        let txid = tx.hash();
        let ctx = EphemeralService::with_backend(
            &[],
            None,
            PqMockBackend {
                tip: 100,
                txs: vec![(txid, MinedHeight::BestChain(block::Height(95)), Arc::clone(&tx))],
                ..PqMockBackend::default()
            },
        )
        .await;
        let reversed = ctx
            .service
            .get_taddress_transactions(Request::new(proto::TransparentAddressBlockFilter {
                address: LEGACY_MAINNET_ADDRESS.into(),
                range: Some(range(50, 10)),
            }))
            .await;
        assert_eq!(reversed.err().map(|e| e.code()), Some(tonic::Code::InvalidArgument));

        // Transaction reported outside the requested [10, 50] bounds aborts the stream.
        let mut out_of_range = ctx
            .service
            .get_taddress_transactions(Request::new(proto::TransparentAddressBlockFilter {
                address: LEGACY_MAINNET_ADDRESS.into(),
                range: Some(range(10, 50)),
            }))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(out_of_range.next().await.unwrap().unwrap_err().code(), tonic::Code::Aborted);

        // Transaction that moved onto a side chain aborts the stream as well.
        let side_ctx = EphemeralService::with_backend(
            &[],
            None,
            PqMockBackend {
                tip: 100,
                txs: vec![(txid, MinedHeight::SideChain, tx)],
                ..PqMockBackend::default()
            },
        )
        .await;
        let mut side_stream = side_ctx
            .service
            .get_taddress_transactions(Request::new(proto::TransparentAddressBlockFilter {
                address: LEGACY_MAINNET_ADDRESS.into(),
                range: Some(range(10, 95)),
            }))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(side_stream.next().await.unwrap().unwrap_err().code(), tonic::Code::Aborted);
    });
}

#[test]
fn compact_6_descending_range_to_genesis_no_underflow() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let records = mixed_records(3);
        let ctx = EphemeralService::with_backend(&records, Some(2), EmptyChain).await;
        let stream = ctx.service.range(range(1, 0), false).await.unwrap();
        let blocks: Vec<_> = stream.map(Result::unwrap).collect().await;
        assert_eq!(blocks.len(), 2);
    });
}

#[test]
fn cap_7_batch_invalid_address_precedes_pq_unimplemented() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let ctx = EphemeralService::with_backend(
            &[],
            None,
            PqMockBackend { pq_enabled: false, ..PqMockBackend::default() },
        )
        .await;
        let valid_pq =
            TransparentAddress::pq(&Network::Mainnet, PqLock::new(0, 1, [0x42; 32]).unwrap())
                .to_string();
        let wrong_net = TransparentAddress::pq(
            &Network::new_default_testnet(),
            PqLock::new(0, 1, [0x42; 32]).unwrap(),
        )
        .to_string();
        let err = ctx
            .service
            .get_address_utxos(Request::new(proto::GetAddressUtxosArg {
                addresses: vec![valid_pq, wrong_net],
                start_height: 0,
                max_entries: 0,
            }))
            .await
            .unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
    });
}
