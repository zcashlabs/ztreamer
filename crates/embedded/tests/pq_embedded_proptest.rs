//! Property-based conformance tests for `ztreamer-embedded` (`InProcessBackend`) over real
//! Regtest `zakura_state` NU8 chains (`backend-1`, `utxo-1..4`), verifying mixed legacy + PQ UTXOs,
//! shared `n + j` outpoints, same-block spends, and chain-order sorting.

use std::{
    collections::{HashMap, HashSet},
    env,
    sync::Arc,
};

use proptest::{
    collection::vec, proptest, strategy::Strategy, test_runner::Config as ProptestConfig,
};
use tokio::runtime::Runtime;
use tower::ServiceExt as _;
use zakura_chain::{
    amount::{Amount, NonNegative},
    block::{self, Block, Height},
    history_tree::HistoryTree,
    ironwood, orchard,
    parameters::{Network, NetworkUpgrade, testnet::RegtestParameters},
    sapling,
    serialization::BytesInDisplayOrder as _,
    transaction::{self, LockTime, Transaction, v7::V7Fields},
    transparent::{self, Address, OutPoint},
};
use zakura_state::{Config, Request};
use ztreamer_backend::{
    AddressUtxo, AddressUtxoOutput, PqLock, StateBackend as _, TransparentAddress,
};
use ztreamer_embedded::InProcessBackend;

const DEFAULT_EMBEDDED_CASES: u32 = 8;

fn proptest_cases(default_cases: u32) -> u32 {
    env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(default_cases)
}

#[derive(Clone, Debug)]
struct PlannedTx {
    spend_same_block_or_prior: bool,
    legacy_outputs: Vec<(bool, u64)>,
    pq_outputs: Vec<(u8, u64)>,
}

fn arb_block_plan() -> impl Strategy<Value = Vec<Vec<PlannedTx>>> {
    let planned_tx =
        (
            proptest::bool::ANY,
            vec((proptest::bool::ANY, 1_000u64..=10_000u64), 0..=2),
            vec((0u8..=2u8, 1_000u64..=10_000u64), 1..=2),
        )
            .prop_map(|(spend_same_block_or_prior, legacy_outputs, pq_outputs)| {
                PlannedTx { spend_same_block_or_prior, legacy_outputs, pq_outputs }
            });
    vec(vec(planned_tx, 1..=3), 2..=4)
}

fn amount(zatoshis: u64) -> Amount<NonNegative> {
    Amount::try_from(zatoshis).expect("valid test amount")
}

const fn bonsai_lock(seed: u8) -> (PqLock, transparent::PqLock) {
    let commitment = [seed; transparent::PQ_COMMITMENT_BYTES];
    let backend = PqLock::new(0, 1, commitment).unwrap();
    let zakura = transparent::PqLock { parameters: transparent::PqParameters::Bonsai, commitment };
    (backend, zakura)
}

fn coinbase_tx(height: Height, value: u64, address: &Address) -> Arc<Transaction> {
    Arc::new(Transaction::V1 {
        inputs: vec![transparent::Input::Coinbase {
            height,
            data: vec![0x00; 8],
            sequence: u32::MAX,
        }],
        outputs: vec![transparent::Output::new(amount(value), address.script())],
        lock_time: LockTime::unlocked(),
    })
}

fn v7_tx(
    nonce: u32,
    legacy_inputs: &[OutPoint],
    legacy_outputs: Vec<transparent::Output>,
    pq_inputs: &[OutPoint],
    pq_outputs: Vec<transparent::PqOutput>,
) -> Arc<Transaction> {
    Arc::new(Transaction::V7 {
        network_upgrade: NetworkUpgrade::Nu8,
        lock_time: LockTime::Height(Height(nonce)),
        expiry_height: Height(0),
        inputs: legacy_inputs
            .iter()
            .map(|outpoint| transparent::Input::PrevOut {
                outpoint: *outpoint,
                unlock_script: transparent::Script::new(&[]),
                sequence: u32::MAX,
            })
            .collect(),
        outputs: legacy_outputs,
        sapling_shielded_data: None,
        orchard_shielded_data: None,
        ironwood_shielded_data: None,
        v7_fields: Box::new(V7Fields {
            pq_inputs: pq_inputs
                .iter()
                .map(|outpoint| transparent::PqInput {
                    outpoint: *outpoint,
                    sequence: u32::MAX,
                    unlock_script: transparent::Script::new(&[0x01]),
                })
                .collect(),
            pq_outputs,
            ..V7Fields::default()
        }),
    })
}

fn child_block(
    network: &Network,
    parent: &Block,
    transactions: Vec<Arc<Transaction>>,
    history_tree: &mut HistoryTree,
) -> Arc<Block> {
    let merkle_root = transactions.iter().collect();
    let commitment_bytes = history_tree
        .hash()
        .map(|root| root.bytes_in_serialized_order().into())
        .unwrap_or_else(|| [0u8; 32].into());
    let header = block::Header {
        previous_block_hash: parent.hash(),
        merkle_root,
        commitment_bytes,
        ..*parent.header
    };
    let block = Arc::new(Block { header: Arc::new(header), transactions });
    let sapling_root = sapling::tree::NoteCommitmentTree::default().root();
    let orchard_root = orchard::tree::NoteCommitmentTree::default().root();
    let ironwood_root = ironwood::tree::NoteCommitmentTree::default().root();
    history_tree.push(network, &block, &sapling_root, &orchard_root, &ironwood_root).unwrap();
    block
}

fn verify_embedded_chain_plan(plan: &[Vec<PlannedTx>], force_zero_based_pq_index: bool) {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let network = Network::new_regtest(RegtestParameters::default());
        let coinbase_addr = Address::from_script_hash(network.t_addr_kind(), [0x10; 20]);
        let leg_addrs = [
            Address::from_script_hash(network.t_addr_kind(), [0x20; 20]),
            Address::from_script_hash(network.t_addr_kind(), [0x30; 20]),
        ];
        let pq_locks = [bonsai_lock(0x0a), bonsai_lock(0x0b), bonsai_lock(0x0c)];
        let pq_addrs = pq_locks.map(|(l, _)| TransparentAddress::pq(&network, l));

        let genesis = block::genesis::regtest_genesis_block();
        let mut history_tree = HistoryTree::default();
        let seed_tx = coinbase_tx(Height(1), 500_000, &leg_addrs[0]);
        let block1 = child_block(&network, &genesis, vec![Arc::clone(&seed_tx)], &mut history_tree);

        let mut live_legacy = vec![OutPoint { hash: seed_tx.hash(), index: 0 }];
        let mut live_pq: Vec<(OutPoint, TransparentAddress)> = Vec::new();
        let mut expected_utxos: Vec<AddressUtxo> = Vec::new();
        let mut expected_txids: HashMap<TransparentAddress, Vec<transaction::Hash>> =
            HashMap::new();
        let mut nonce: u32 = 1;

        let mut blocks = vec![genesis, block1];
        for (offset, tx_plans) in plan.iter().enumerate() {
            let height = Height((offset + 2) as u32);
            let mut txs = vec![coinbase_tx(height, 1_000, &coinbase_addr)];
            for tx_plan in tx_plans {
                let leg_in = live_legacy.pop();
                let pq_in = if tx_plan.spend_same_block_or_prior && !live_pq.is_empty() {
                    Some(live_pq.remove(0))
                } else {
                    None
                };
                let leg_ins: Vec<OutPoint> = leg_in.into_iter().collect();
                let pq_ins: Vec<OutPoint> = pq_in.iter().map(|(op, _)| *op).collect();
                let leg_outs: Vec<transparent::Output> = tx_plan
                    .legacy_outputs
                    .iter()
                    .map(|&(use_b, val)| {
                        let a = leg_addrs[usize::from(use_b)];
                        transparent::Output::new(amount(val), a.script())
                    })
                    .collect();
                let pq_outs: Vec<transparent::PqOutput> = tx_plan
                    .pq_outputs
                    .iter()
                    .map(|&(key_i, val)| transparent::PqOutput {
                        value: amount(val),
                        lock: pq_locks[usize::from(key_i)].1,
                    })
                    .collect();

                let tx = v7_tx(nonce, &leg_ins, leg_outs.clone(), &pq_ins, pq_outs);
                nonce += 1;
                let txid = tx.hash();
                let mut touched = HashSet::new();

                for op in &leg_ins {
                    expected_utxos.retain(|u| u.outpoint != *op);
                }
                if let Some((op, addr)) = pq_in {
                    expected_utxos.retain(|u| u.outpoint != op);
                    touched.insert(addr);
                }

                let leg_count = leg_outs.len() as u32;
                for (i, (&(use_b, val), out)) in
                    tx_plan.legacy_outputs.iter().zip(leg_outs).enumerate()
                {
                    let addr = TransparentAddress::Legacy(leg_addrs[usize::from(use_b)]);
                    let op = OutPoint { hash: txid, index: i as u32 };
                    if !use_b {
                        live_legacy.push(op);
                    }
                    expected_utxos.push(AddressUtxo {
                        address: addr,
                        outpoint: op,
                        output: AddressUtxoOutput::Legacy(out),
                        height,
                    });
                    touched.insert(addr);
                    let _ = val;
                }
                for (j, &(key_i, val)) in tx_plan.pq_outputs.iter().enumerate() {
                    let idx =
                        if force_zero_based_pq_index { j as u32 } else { leg_count + j as u32 };
                    let addr = pq_addrs[usize::from(key_i)];
                    let op = OutPoint { hash: txid, index: idx };
                    live_pq.push((op, addr));
                    expected_utxos.push(AddressUtxo {
                        address: addr,
                        outpoint: op,
                        output: AddressUtxoOutput::Pq {
                            value: amount(val),
                            lock: pq_locks[usize::from(key_i)].0,
                        },
                        height,
                    });
                    touched.insert(addr);
                }
                for addr in touched {
                    expected_txids.entry(addr).or_default().push(txid);
                }
                txs.push(tx);
            }
            let next = child_block(&network, blocks.last().unwrap(), txs, &mut history_tree);
            blocks.push(next);
        }

        let zakura_state::InitializedState { mut state, read_state, .. } =
            zakura_state::init(Config::ephemeral(), &network, Height::MAX, 0).await.unwrap();
        let tip = Height((blocks.len() - 1) as u32);
        for block in blocks {
            (&mut state)
                .oneshot(Request::CommitCheckpointVerifiedBlock(block.into()))
                .await
                .unwrap();
        }
        let backend = InProcessBackend::new(read_state);

        let leg_b = TransparentAddress::Legacy(leg_addrs[1]);
        let watch = HashSet::from([leg_b, pq_addrs[0], pq_addrs[1], pq_addrs[2]]);
        let actual_utxos = backend.address_utxos(watch.clone()).await.unwrap();
        let oracle_utxos: Vec<_> =
            expected_utxos.into_iter().filter(|u| watch.contains(&u.address)).collect();
        assert_eq!(actual_utxos, oracle_utxos);

        let expected_sum: u64 = oracle_utxos.iter().map(|u| u64::from(u.output.value())).sum();
        assert_eq!(backend.address_balance(watch).await.unwrap(), amount(expected_sum));

        for addr in pq_addrs {
            let actual_ids = backend.address_transaction_ids(addr, Height(0)..=tip).await.unwrap();
            let oracle_ids = expected_txids.get(&addr).cloned().unwrap_or_default();
            assert_eq!(actual_ids, oracle_ids);
        }
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(proptest_cases(DEFAULT_EMBEDDED_CASES)))]

    /// `utxo-1..4`, `backend-1`: arbitrary multi-block v7 Regtest chains with mixed legacy + PQ
    /// outputs and cross-block/same-block PQ spends preserve exact `n + j` indices, chain ordering,
    /// balances, and txid history in `InProcessBackend`.
    #[test]
    fn embedded_regtest_mixed_pq_utxos_spends_and_txids_match_ledger_oracle(plan in arb_block_plan()) {
        let _init_guard = zakura_test::init();
        verify_embedded_chain_plan(&plan, false);
    }
}

#[test]
#[should_panic]
fn negative_control_embedded_oracle_catches_zero_based_pq_index() {
    let plan = vec![vec![PlannedTx {
        spend_same_block_or_prior: false,
        legacy_outputs: vec![(true, 2_000)],
        pq_outputs: vec![(0, 3_000)],
    }]];
    verify_embedded_chain_plan(&plan, true);
}
