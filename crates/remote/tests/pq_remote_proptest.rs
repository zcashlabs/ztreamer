//! Property-based conformance tests for `ztreamer-remote` (`backend-1`, `backend-5`, `utxo-1`,
//! `utxo-4`, `reorg-7`), exercising `RemoteBackend` against `MockNode`.

use std::{collections::HashSet, env};

use proptest::{
    collection::vec,
    prop_assert, prop_oneof, proptest,
    strategy::{Just, Strategy},
    test_runner::Config as ProptestConfig,
};
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use zakura_chain::{
    amount::{Amount, NonNegative},
    block::{Block, Height},
    parameters::Network,
    serialization::ZcashDeserializeInto as _,
    transaction::Transaction,
    transparent,
};
use zakura_rpc::client::{GetBlockchainInfoResponse, TransactionObject};
use zakura_test::vectors::BLOCK_MAINNET_1_BYTES;
use ztreamer_backend::{
    AddressUtxo, AddressUtxoOutput, BackendError, MinedHeight, PqLock, StateBackend as _,
    TransparentAddress,
};
use ztreamer_remote::{
    RemoteBackend, RpcClient, ZakuraClient,
    test_utils::{MockNode, Reply},
};

const DEFAULT_REMOTE_CASES: u32 = 16;

fn proptest_cases(default_cases: u32) -> u32 {
    env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(default_cases)
}

fn regtest_network() -> Network {
    Network::new_regtest(Default::default())
}

fn sample_tx() -> std::sync::Arc<Transaction> {
    let block: Block = BLOCK_MAINNET_1_BYTES.zcash_deserialize_into().unwrap();
    block.transactions[0].clone()
}

async fn mock_regtest_node(
    answer: impl Fn(&str, &Value) -> Reply + Send + Sync + 'static,
) -> MockNode {
    let net = regtest_network();
    MockNode::start(move |_, seen| {
        let method = seen.body["method"].as_str().unwrap();
        let params = &seen.body["params"];
        match method {
            "getblockchaininfo" => {
                let mut info = serde_json::to_value(GetBlockchainInfoResponse::default()).unwrap();
                info["chain"] = json!(net.bip70_network_name());
                info["blocks"] = json!(10u32);
                Reply::Result(info)
            }
            "getblockcount" => Reply::Result(json!(10u32)),
            "getblockhash" => Reply::Result(json!(net.genesis_hash().to_string())),
            _ => answer(method, params),
        }
    })
    .await
}

#[derive(Clone, Debug)]
enum RemoteFault {
    NonEmptyScript,
    UnrequestedPqAddress,
    WrongNetworkTestnet,
    MalformedAddressString,
}

fn arb_remote_fault() -> impl Strategy<Value = RemoteFault> {
    prop_oneof![
        Just(RemoteFault::NonEmptyScript),
        Just(RemoteFault::UnrequestedPqAddress),
        Just(RemoteFault::WrongNetworkTestnet),
        Just(RemoteFault::MalformedAddressString),
    ]
}

fn verify_remote_utxos_roundtrip(
    items: &[(bool, [u8; 32], u32, u64, u32)],
    inject_unrequested_leak: bool,
) {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let net = regtest_network();
        let legacy = TransparentAddress::Legacy(transparent::Address::from_pub_key_hash(
            net.t_addr_kind(),
            [0x12; 20],
        ));
        let txid = sample_tx().hash();
        let mut requested = HashSet::from([legacy]);
        let mut json_utxos = Vec::new();
        let mut expected = Vec::new();
        let mut sum: u64 = 0;

        for (i, &(is_pq, commitment, out_idx, value, height)) in items.iter().enumerate() {
            sum += value;
            if is_pq {
                let lock = PqLock::new(0, 1, commitment).unwrap();
                let addr = TransparentAddress::pq(&net, lock);
                requested.insert(addr);
                let json_addr = if inject_unrequested_leak && i == 0 {
                    let other = TransparentAddress::pq(
                        &net,
                        PqLock::new(0, 1, [commitment[0] ^ 0xff; 32]).unwrap(),
                    );
                    other.to_string()
                } else {
                    addr.to_string()
                };
                json_utxos.push(json!({
                    "address": json_addr,
                    "txid": txid.to_string(),
                    "outputIndex": out_idx,
                    "script": "",
                    "satoshis": value,
                    "height": height
                }));
                expected.push(AddressUtxo {
                    address: addr,
                    outpoint: transparent::OutPoint { hash: txid, index: out_idx },
                    output: AddressUtxoOutput::Pq { value: Amount::try_from(value).unwrap(), lock },
                    height: Height(height),
                });
            } else {
                json_utxos.push(json!({
                    "address": legacy.to_string(),
                    "txid": txid.to_string(),
                    "outputIndex": out_idx,
                    "script": "51",
                    "satoshis": value,
                    "height": height
                }));
                expected.push(AddressUtxo {
                    address: legacy,
                    outpoint: transparent::OutPoint { hash: txid, index: out_idx },
                    output: AddressUtxoOutput::Legacy(transparent::Output {
                        value: Amount::try_from(value).unwrap(),
                        lock_script: transparent::Script::new(&[0x51]),
                    }),
                    height: Height(height),
                });
            }
        }

        let payload = Value::Array(json_utxos);
        let mock = mock_regtest_node(move |method, _| match method {
            "getaddressbalance" => Reply::Result(json!({ "balance": sum, "received": sum })),
            "getaddressutxos" => Reply::Result(payload.clone()),
            _ => Reply::Close,
        })
        .await;

        let client = ZakuraClient::new(RpcClient::new(mock.config()).unwrap());
        let backend = RemoteBackend::connect(client, net).await.unwrap();
        assert!(backend.supports_pq_transparent());
        assert_eq!(
            backend.address_balance(requested.clone()).await.unwrap(),
            Amount::<NonNegative>::try_from(sum).unwrap()
        );
        expected.sort_by_key(|utxo| utxo.height);
        assert_eq!(backend.address_utxos(requested).await.unwrap(), expected);
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(proptest_cases(DEFAULT_REMOTE_CASES)))]

    /// `backend-1`, `utxo-1`: mixed legacy + PQ `getaddressutxos` and `getaddressbalance` replies
    /// round-trip cleanly through `RemoteBackend`.
    #[test]
    fn backend_remote_mixed_legacy_and_pq_utxos_roundtrip(
        items in vec(
            (
                proptest::bool::ANY,
                proptest::array::uniform32(proptest::num::u8::ANY),
                0u32..=10,
                1u64..=50_000,
                1u32..=10,
            ),
            1..=4,
        )
    ) {
        let _init_guard = zakura_test::init();
        verify_remote_utxos_roundtrip(&items, false);
    }

    /// `backend-5`: `RemoteBackend::address_utxos` rejects malformed scripts, unrequested PQ
    /// addresses, wrong-network addresses, and invalid address strings fail-closed.
    #[test]
    fn backend_5_malformed_remote_pq_utxos_fail_closed(
        commitment in proptest::array::uniform32(proptest::num::u8::ANY),
        fault in arb_remote_fault(),
    ) {
        let _init_guard = zakura_test::init();
        let rt = Runtime::new().unwrap();
        rt.block_on(async {
            let net = regtest_network();
            let requested = TransparentAddress::pq(&net, PqLock::new(0, 1, commitment).unwrap());
            let mut other_c = commitment;
            other_c[0] ^= 0x01;
            let unrequested = TransparentAddress::pq(&net, PqLock::new(0, 1, other_c).unwrap());
            let testnet_pq = TransparentAddress::pq(
                &Network::new_default_testnet(),
                PqLock::new(0, 1, commitment).unwrap(),
            );
            let txid = sample_tx().hash().to_string();

            let (addr, script) = match fault {
                RemoteFault::NonEmptyScript => (requested.to_string(), "51"),
                RemoteFault::UnrequestedPqAddress => (unrequested.to_string(), ""),
                RemoteFault::WrongNetworkTestnet => (testnet_pq.to_string(), ""),
                RemoteFault::MalformedAddressString => ("tu1invalid".to_owned(), ""),
            };
            let reply = json!([{
                "address": addr,
                "txid": txid,
                "outputIndex": 0,
                "script": script,
                "satoshis": 1_000,
                "height": 2
            }]);
            let mock = mock_regtest_node(move |method, _| match method {
                "getaddressbalance" => Reply::Result(json!({ "balance": 0, "received": 0 })),
                "getaddressutxos" => Reply::Result(reply.clone()),
                _ => Reply::Close,
            })
            .await;

            let client = ZakuraClient::new(RpcClient::new(mock.config()).unwrap());
            let backend = RemoteBackend::connect(client, net).await.unwrap();
            let err = backend.address_utxos(HashSet::from([requested])).await.unwrap_err();
            prop_assert!(
                matches!(err, BackendError::Unexpected(_) | BackendError::Unavailable(_)),
                "unexpected backend error: {err}"
            );
            Ok(())
        })?;
    }
}

#[test]
#[should_panic]
fn negative_control_remote_catches_unrequested_pq_utxo() {
    verify_remote_utxos_roundtrip(&[(true, [0x77; 32], 1, 5_000, 2)], true);
}

#[test]
fn reorg_7_sidechain_minus_one_height_distinguished() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let tx = sample_tx();
        let txid = tx.hash();
        let mut obj = serde_json::to_value(TransactionObject::from_transaction(
            tx,
            None,
            None,
            &regtest_network(),
            None,
            None,
            Some(false),
            txid,
        ))
        .unwrap();
        obj["height"] = json!(-1);
        let mock = mock_regtest_node(move |method, _| match method {
            "getaddressbalance" => Reply::Result(json!({ "balance": 0, "received": 0 })),
            "getrawtransaction" => Reply::Result(obj.clone()),
            _ => Reply::Close,
        })
        .await;
        let client = ZakuraClient::new(RpcClient::new(mock.config()).unwrap());
        let backend = RemoteBackend::connect(client, regtest_network()).await.unwrap();
        let found = backend.transaction(txid).await.unwrap().unwrap();
        assert_eq!(found.height, MinedHeight::SideChain);
        assert_eq!(found.height.to_proto_height(), u64::MAX);
    });
}

#[test]
fn utxo_4_remote_utxos_sorted_by_height() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let net = regtest_network();
        let lock = PqLock::new(0, 1, [0x55; 32]).unwrap();
        let pq = TransparentAddress::pq(&net, lock);
        let txid = sample_tx().hash().to_string();
        let mock = mock_regtest_node(move |method, _| match method {
            "getaddressbalance" => Reply::Result(json!({ "balance": 0, "received": 0 })),
            "getaddressutxos" => Reply::Result(json!([
                { "address": pq.to_string(), "txid": txid, "outputIndex": 0, "script": "", "satoshis": 100, "height": 9 },
                { "address": pq.to_string(), "txid": txid, "outputIndex": 1, "script": "", "satoshis": 200, "height": 2 }
            ])),
            _ => Reply::Close,
        })
        .await;
        let client = ZakuraClient::new(RpcClient::new(mock.config()).unwrap());
        let backend = RemoteBackend::connect(client, net).await.unwrap();
        let utxos = backend.address_utxos(HashSet::from([pq])).await.unwrap();
        assert!(utxos[0].height <= utxos[1].height);
    });
}
