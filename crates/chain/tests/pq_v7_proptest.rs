//! Property-based conformance tests for ZIP 248 v7 + PQ-amended transaction parsing in
//! `ztreamer-chain` (`parse-1..5`, `parse-10`, `compact-2`, `compact-5`), using Zakura's
//! `proptest` conventions and negative controls.

use std::env;

use proptest::{
    collection::vec,
    prop_assert, prop_oneof, proptest,
    strategy::{Just, Strategy},
    test_runner::Config as ProptestConfig,
};
use zakura_chain::{block, transaction};
use ztreamer_chain::{
    epk_shift::shifted_ephemeral_key,
    parser::{TransactionParseError, parse_block, parse_transaction},
    types::{CompactSaplingOutput, CompactShieldedAction, Digest, EphemeralKey, RawIndexBlock},
};

const DEFAULT_V7_CASES: u32 = 64;
const V7_HEADER: u32 = 7 | (1 << 31);
const UNKNOWN_V7_GROUP_ID: u32 = 0x7461_6368;
const ZIP248_V7_GROUP_ID: u32 = 0x8787_a320;
const ZAKURA_V7_GROUP_ID: u32 = 0xffff_fff7;
const HEADER_PREFIX_BYTES: usize = 140;
const COMPACT_CIPHERTEXT_BYTES: usize = 52;

type BundleEntry = ((u32, u32), Vec<u8>);

fn proptest_cases(default_cases: u32) -> u32 {
    env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(default_cases)
}

#[derive(Clone, Debug)]
struct GeneratedV7Tx {
    deltas: Vec<((u32, u32), i64)>,
    legacy_inputs: usize,
    legacy_outputs: usize,
    pq_inputs: usize,
    pq_outputs: usize,
    include_coinbase: bool,
    sapling_spends: Vec<Digest>,
    sapling_outputs: Vec<CompactSaplingOutput>,
    orchard_actions: Vec<CompactShieldedAction>,
    ironwood_actions: Vec<CompactShieldedAction>,
    include_unknown_bundle: bool,
}

fn arb_digest() -> impl Strategy<Value = Digest> {
    proptest::array::uniform32(proptest::num::u8::ANY)
}

fn arb_sapling_output() -> impl Strategy<Value = CompactSaplingOutput> {
    (arb_digest(), arb_digest(), vec(proptest::num::u8::ANY, COMPACT_CIPHERTEXT_BYTES)).prop_map(
        |(cmu, ephemeral_key, ct)| CompactSaplingOutput {
            cmu,
            ephemeral_key,
            ciphertext: ct.try_into().unwrap(),
        },
    )
}

fn arb_shielded_action() -> impl Strategy<Value = CompactShieldedAction> {
    (
        arb_digest(),
        arb_digest(),
        arb_digest(),
        vec(proptest::num::u8::ANY, COMPACT_CIPHERTEXT_BYTES),
    )
        .prop_map(|(nullifier, commitment, ephemeral_key, ct)| CompactShieldedAction {
            nullifier,
            commitment,
            ephemeral_key,
            ephemeral_key_shifted: shifted_ephemeral_key(&ephemeral_key),
            ciphertext: ct.try_into().unwrap(),
        })
}

fn arb_nonzero_delta() -> impl Strategy<Value = i64> {
    prop_oneof![-1_000_000_000_i64..=-1_i64, 1_i64..=1_000_000_000_i64]
}

fn arb_v7_tx() -> impl Strategy<Value = GeneratedV7Tx> {
    (
        0usize..=2,
        0usize..=2,
        0usize..=2,
        0usize..=2,
        proptest::bool::ANY,
        vec(arb_digest(), 0..=2),
        vec(arb_sapling_output(), 0..=2),
        vec(arb_shielded_action(), 0..=2),
        vec(arb_shielded_action(), 0..=2),
        proptest::bool::ANY,
        arb_nonzero_delta(),
        arb_nonzero_delta(),
    )
        .prop_map(
            |(
                legacy_inputs,
                legacy_outputs,
                pq_inputs,
                pq_outputs,
                include_coinbase,
                sapling_spends,
                sapling_outputs,
                orchard_actions,
                ironwood_actions,
                include_unknown_bundle,
                delta_t,
                delta_fee,
            )| {
                let pq_inputs = if include_coinbase { 0 } else { pq_inputs };
                let legacy_inputs = if include_coinbase { 0 } else { legacy_inputs };
                let mut deltas = vec![((0, 0), delta_t), ((5, 0), delta_fee)];
                if !sapling_spends.is_empty() || !sapling_outputs.is_empty() {
                    deltas.push(((2, 0), -500));
                }
                if !orchard_actions.is_empty() {
                    deltas.push(((3, 0), 300));
                }
                if !ironwood_actions.is_empty() {
                    deltas.push(((4, 0), 200));
                }
                deltas.sort_by_key(|((bt, _), _)| *bt);
                GeneratedV7Tx {
                    deltas,
                    legacy_inputs,
                    legacy_outputs,
                    pq_inputs,
                    pq_outputs,
                    include_coinbase,
                    sapling_spends,
                    sapling_outputs,
                    orchard_actions,
                    ironwood_actions,
                    include_unknown_bundle,
                }
            },
        )
}

fn push_compact_size(out: &mut Vec<u8>, value: usize) {
    match value {
        0..=252 => out.push(value as u8),
        253..=0xffff => {
            out.push(253);
            out.extend_from_slice(&(value as u16).to_le_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(254);
            out.extend_from_slice(&(value as u32).to_le_bytes());
        }
        _ => {
            out.push(255);
            out.extend_from_slice(&(value as u64).to_le_bytes());
        }
    }
}

fn build_v7_transparent_effect(tx: &GeneratedV7Tx) -> Vec<u8> {
    let mut out = Vec::new();
    push_compact_size(&mut out, tx.legacy_inputs);
    for i in 0..tx.legacy_inputs {
        out.extend_from_slice(&[i as u8 + 1; 32]);
        out.extend_from_slice(&(i as u32).to_le_bytes());
        push_compact_size(&mut out, 2);
        out.extend_from_slice(&[0x51, 0x75]);
        out.extend_from_slice(&u32::MAX.to_le_bytes());
    }
    push_compact_size(&mut out, tx.legacy_outputs);
    for i in 0..tx.legacy_outputs {
        out.extend_from_slice(&((i as u64 + 1) * 1_000).to_le_bytes());
        push_compact_size(&mut out, 1);
        out.push(0x51);
    }
    push_compact_size(&mut out, tx.pq_inputs);
    for i in 0..tx.pq_inputs {
        out.extend_from_slice(&[i as u8 + 0x40; 32]);
        out.extend_from_slice(&((tx.legacy_outputs + i) as u32).to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
    }
    push_compact_size(&mut out, tx.pq_outputs);
    for i in 0..tx.pq_outputs {
        out.extend_from_slice(&((i as u64 + 1) * 2_500).to_le_bytes());
        out.push(0);
        out.push(1);
        out.extend_from_slice(&[i as u8 + 0x80; 32]);
    }
    if tx.legacy_inputs + tx.pq_inputs > 0 {
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    out
}

fn build_v7_sapling_effect(spends: &[Digest], outputs: &[CompactSaplingOutput]) -> Vec<u8> {
    let mut out = Vec::new();
    push_compact_size(&mut out, spends.len());
    for nf in spends {
        out.extend_from_slice(&[0u8; 32]);
        out.extend_from_slice(nf);
        out.extend_from_slice(&[0u8; 32]);
    }
    push_compact_size(&mut out, outputs.len());
    for o in outputs {
        out.extend_from_slice(&[0u8; 32]);
        out.extend_from_slice(&o.cmu);
        out.extend_from_slice(&o.ephemeral_key);
        out.extend_from_slice(&o.ciphertext);
        out.extend_from_slice(&[0u8; 580 - COMPACT_CIPHERTEXT_BYTES + 80]);
    }
    out
}

fn build_v7_orchard_effect(actions: &[CompactShieldedAction]) -> Vec<u8> {
    let mut out = Vec::new();
    push_compact_size(&mut out, actions.len());
    for a in actions {
        out.extend_from_slice(&[0u8; 32]);
        out.extend_from_slice(&a.nullifier);
        out.extend_from_slice(&[0u8; 32]);
        out.extend_from_slice(&a.commitment);
        out.extend_from_slice(&a.ephemeral_key);
        out.extend_from_slice(&a.ciphertext);
        out.extend_from_slice(&[0u8; 580 - COMPACT_CIPHERTEXT_BYTES + 80]);
    }
    out.push(0x03);
    out
}

fn encode_v7_raw(
    header: u32,
    group_id: u32,
    deltas: &[((u32, u32), i64)],
    effects: &[BundleEntry],
    auths: &[BundleEntry],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&header.to_le_bytes());
    out.extend_from_slice(&group_id.to_le_bytes());
    out.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    out.extend_from_slice(&100u32.to_le_bytes());
    push_compact_size(&mut out, deltas.len());
    for &((bt, bv), v) in deltas {
        push_compact_size(&mut out, bt as usize);
        push_compact_size(&mut out, bv as usize);
        out.extend_from_slice(&v.to_le_bytes());
    }
    for map in [effects, auths] {
        push_compact_size(&mut out, map.len());
        for ((bt, bv), payload) in map {
            push_compact_size(&mut out, *bt as usize);
            push_compact_size(&mut out, *bv as usize);
            push_compact_size(&mut out, payload.len());
            out.extend_from_slice(payload);
        }
    }
    out
}

fn encode_generated_v7(tx: &GeneratedV7Tx) -> (Vec<BundleEntry>, Vec<BundleEntry>) {
    let mut effects = Vec::new();
    let mut auths = Vec::new();
    effects.push(((0, 0), build_v7_transparent_effect(tx)));
    if tx.pq_inputs > 0 {
        auths.push(((0, 0), vec![0x01; tx.pq_inputs * 4]));
    }
    if tx.include_coinbase {
        effects.push(((1, 0), vec![0x01, 0x00, 0x00]));
    }
    if !tx.sapling_spends.is_empty() || !tx.sapling_outputs.is_empty() {
        effects.push(((2, 0), build_v7_sapling_effect(&tx.sapling_spends, &tx.sapling_outputs)));
        auths.push(((2, 0), vec![0xde]));
    }
    if !tx.orchard_actions.is_empty() {
        effects.push(((3, 0), build_v7_orchard_effect(&tx.orchard_actions)));
        auths.push(((3, 0), vec![0xad]));
    }
    if !tx.ironwood_actions.is_empty() {
        effects.push(((4, 0), build_v7_orchard_effect(&tx.ironwood_actions)));
        auths.push(((4, 0), vec![0xbe]));
    }
    if tx.include_unknown_bundle {
        effects.push(((9, 0), vec![0xca, 0xfe]));
        auths.push(((9, 0), vec![0x01]));
    }
    (effects, auths)
}

fn build_raw_block(tx_bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; HEADER_PREFIX_BYTES];
    out[0..4].copy_from_slice(&4u32.to_le_bytes());
    out[4..36].copy_from_slice(&[0x11; 32]);
    out[100..104].copy_from_slice(&1_700_000_000u32.to_le_bytes());
    push_compact_size(&mut out, 0);
    push_compact_size(&mut out, 1);
    out.extend_from_slice(tx_bytes);
    out
}

#[derive(Clone, Debug)]
enum MapMutation {
    DuplicateDeltaType,
    DescendingDeltaType,
    ZeroDelta,
    MismatchedVariant,
    AuthWithoutEffect,
    UnsupportedShieldedVariant(u32),
    EmptySaplingBundle,
    EmptyOrchardBundle,
    MissingShieldedAuth,
}

fn arb_map_mutation() -> impl Strategy<Value = MapMutation> {
    prop_oneof![
        Just(MapMutation::DuplicateDeltaType),
        Just(MapMutation::DescendingDeltaType),
        Just(MapMutation::ZeroDelta),
        Just(MapMutation::MismatchedVariant),
        Just(MapMutation::AuthWithoutEffect),
        (1u32..=9).prop_map(MapMutation::UnsupportedShieldedVariant),
        Just(MapMutation::EmptySaplingBundle),
        Just(MapMutation::EmptyOrchardBundle),
        Just(MapMutation::MissingShieldedAuth),
    ]
}

fn assert_v7_parse_matches_oracle(tx: &GeneratedV7Tx, force_sapling_mismatch: bool) {
    let (effects, auths) = encode_generated_v7(tx);
    let raw = encode_v7_raw(V7_HEADER, ZIP248_V7_GROUP_ID, &tx.deltas, &effects, &auths);
    let txid = transaction::Hash([0x22; 32]);
    let parsed = parse_transaction(&raw, txid, 3).expect("valid v7+PQ envelope must parse");
    assert_eq!(parsed.index, 3);
    assert_eq!(parsed.txid, txid);
    if force_sapling_mismatch {
        assert_eq!(parsed.sapling_spends.len(), tx.sapling_spends.len() + 1);
    } else {
        assert_eq!(parsed.sapling_spends, tx.sapling_spends);
    }
    assert_eq!(parsed.sapling_outputs, tx.sapling_outputs);
    assert_eq!(parsed.orchard_actions, tx.orchard_actions);
    assert_eq!(parsed.ironwood_actions, tx.ironwood_actions);

    let block_raw = RawIndexBlock {
        height: block::Height(10),
        hash: block::Hash([0x33; 32]),
        bytes: build_raw_block(&raw),
        txids: vec![txid],
    };
    let parsed_block = parse_block(&block_raw).expect("block with v7+PQ tx must parse");
    assert_eq!(parsed_block.sapling_additions, u32::try_from(tx.sapling_outputs.len()).unwrap());
    assert_eq!(parsed_block.orchard_additions, u32::try_from(tx.orchard_actions.len()).unwrap());
    assert_eq!(parsed_block.ironwood_additions, u32::try_from(tx.ironwood_actions.len()).unwrap());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(proptest_cases(DEFAULT_V7_CASES)))]

    /// `parse-1`, `parse-2`, `parse-4`, `parse-5`: valid v7 + PQ-amended envelopes parse across
    /// arbitrary combinations of legacy, PQ, coinbase, Sapling, Orchard, Ironwood, and unknown bundles.
    #[test]
    fn parse_2_v7_pq_envelopes_parse_and_extract_exact_shielded_fields(tx in arb_v7_tx()) {
        let _init_guard = zakura_test::init();
        assert_v7_parse_matches_oracle(&tx, false);
    }

    /// `parse-2`: every ZIP 248 structural rule violation (`InvalidV7Bundle`) is rejected fail-closed.
    #[test]
    fn parse_2_v7_bundle_map_mutations_fail_closed(
        tx in arb_v7_tx(),
        mutation in arb_map_mutation(),
    ) {
        let _init_guard = zakura_test::init();
        let (mut effects, mut auths) = encode_generated_v7(&tx);
        let mut deltas = tx.deltas.clone();
        match mutation {
            MapMutation::DuplicateDeltaType => {
                deltas.push(((0, 0), 10));
                deltas.sort_by_key(|((bt, _), _)| *bt);
            }
            MapMutation::DescendingDeltaType => {
                deltas = vec![((5, 0), 1), ((0, 0), 2)];
            }
            MapMutation::ZeroDelta => {
                deltas[0].1 = 0;
            }
            MapMutation::MismatchedVariant => {
                deltas.push(((8, 0), 42));
                effects.push(((8, 1), vec![0x01]));
                deltas.sort_by_key(|((bt, _), _)| *bt);
                effects.sort_by_key(|((bt, _), _)| *bt);
            }
            MapMutation::AuthWithoutEffect => {
                auths.push(((11, 0), vec![0xaa]));
                auths.sort_by_key(|((bt, _), _)| *bt);
            }
            MapMutation::UnsupportedShieldedVariant(variant) => {
                deltas.retain(|((bt, _), _)| *bt != 3);
                effects.retain(|((bt, _), _)| *bt != 3);
                auths.retain(|((bt, _), _)| *bt != 3);
                effects.push(((3, variant), vec![0x00, 0x03]));
                auths.push(((3, variant), vec![0x01]));
                effects.sort_by_key(|((bt, _), _)| *bt);
                auths.sort_by_key(|((bt, _), _)| *bt);
            }
            MapMutation::EmptySaplingBundle => {
                deltas.retain(|((bt, _), _)| *bt != 2);
                effects.retain(|((bt, _), _)| *bt != 2);
                auths.retain(|((bt, _), _)| *bt != 2);
                effects.push(((2, 0), vec![0x00, 0x00]));
                auths.push(((2, 0), vec![0x01]));
                effects.sort_by_key(|((bt, _), _)| *bt);
                auths.sort_by_key(|((bt, _), _)| *bt);
            }
            MapMutation::EmptyOrchardBundle => {
                deltas.retain(|((bt, _), _)| *bt != 3);
                effects.retain(|((bt, _), _)| *bt != 3);
                auths.retain(|((bt, _), _)| *bt != 3);
                effects.push(((3, 0), vec![0x00, 0x03]));
                auths.push(((3, 0), vec![0x01]));
                effects.sort_by_key(|((bt, _), _)| *bt);
                auths.sort_by_key(|((bt, _), _)| *bt);
            }
            MapMutation::MissingShieldedAuth => {
                deltas.retain(|((bt, _), _)| *bt != 4);
                effects.retain(|((bt, _), _)| *bt != 4);
                auths.retain(|((bt, _), _)| *bt != 4);
                effects.push(((4, 0), build_v7_orchard_effect(&[CompactShieldedAction {
                    nullifier: [1; 32],
                    commitment: [2; 32],
                    ephemeral_key: EphemeralKey::default(),
                    ephemeral_key_shifted: None,
                    ciphertext: [0u8; COMPACT_CIPHERTEXT_BYTES],
                }])));
                effects.sort_by_key(|((bt, _), _)| *bt);
            }
        }
        let raw = encode_v7_raw(V7_HEADER, ZIP248_V7_GROUP_ID, &deltas, &effects, &auths);
        let err = parse_transaction(&raw, transaction::Hash([0x55; 32]), 0).unwrap_err();
        prop_assert!(
            matches!(err, TransactionParseError::InvalidV7Bundle { .. }),
            "expected InvalidV7Bundle, got {err:?}"
        );
    }

    /// `parse-1`, `parse-10`: wrong header/group ID, non-canonical CompactSize, truncation, and
    /// trailing bytes past `mAuthBundles` all fail without panicking.
    #[test]
    fn parse_1_10_header_compact_size_truncation_and_trailing_rejected(
        tx in arb_v7_tx(),
        cut_ratio in 0usize..=99,
        non_minimal_byte in 0u8..=252,
        bad_group in prop_oneof![Just(0x26a7_270a_u32), Just(0xd884_b698_u32), Just(0x0000_0000_u32)],
    ) {
        let _init_guard = zakura_test::init();
        let (effects, auths) = encode_generated_v7(&tx);
        let raw = encode_v7_raw(V7_HEADER, ZIP248_V7_GROUP_ID, &tx.deltas, &effects, &auths);
        let txid = transaction::Hash([0x44; 32]);

        // Unoverwintered v7 header.
        let non_overwintered = encode_v7_raw(7, ZIP248_V7_GROUP_ID, &tx.deltas, &effects, &auths);
        let err = parse_transaction(&non_overwintered, txid, 0).unwrap_err();
        prop_assert!(
            matches!(err, TransactionParseError::UnsupportedHeader { .. }),
            "expected UnsupportedHeader, got {err:?}"
        );

        // Wrong nVersionGroupId.
        let wrong_group = encode_v7_raw(V7_HEADER, bad_group, &tx.deltas, &effects, &auths);
        let err = parse_transaction(&wrong_group, txid, 0).unwrap_err();
        prop_assert!(
            matches!(err, TransactionParseError::VersionGroup { .. }),
            "expected VersionGroup, got {err:?}"
        );

        // Trailing bytes after mAuthBundles.
        let mut with_trailing = raw.clone();
        with_trailing.push(0x00);
        let err = parse_transaction(&with_trailing, txid, 0).unwrap_err();
        prop_assert!(
            matches!(err, TransactionParseError::TrailingBytes { .. }),
            "expected TrailingBytes, got {err:?}"
        );

        // Arbitrary truncation.
        let cut = (raw.len().saturating_sub(1) * cut_ratio) / 100;
        prop_assert!(parse_transaction(&raw[..cut], txid, 0).is_err());

        // Non-minimal CompactSize prefix in mValuePoolDeltas count.
        let mut non_canonical = raw[..16].to_vec();
        non_canonical.push(253);
        non_canonical.extend_from_slice(&u16::from(non_minimal_byte).to_le_bytes());
        non_canonical.extend_from_slice(&raw[17..]);
        let err = parse_transaction(&non_canonical, txid, 0).unwrap_err();
        prop_assert!(
            matches!(err, TransactionParseError::NonCanonicalCompactSize { .. }),
            "expected NonCanonicalCompactSize, got {err:?}"
        );
    }
}

#[test]
#[should_panic]
fn negative_control_v7_oracle_catches_shielded_count_mismatch() {
    let tx = GeneratedV7Tx {
        deltas: vec![((0, 0), -10)],
        legacy_inputs: 1,
        legacy_outputs: 1,
        pq_inputs: 0,
        pq_outputs: 1,
        include_coinbase: false,
        sapling_spends: Vec::new(),
        sapling_outputs: Vec::new(),
        orchard_actions: Vec::new(),
        ironwood_actions: Vec::new(),
        include_unknown_bundle: false,
    };
    assert_v7_parse_matches_oracle(&tx, true);
}

#[test]
fn parse_1_zip248_final_version_group_id() {
    let zip248 = encode_v7_raw(V7_HEADER, ZIP248_V7_GROUP_ID, &[], &[((0, 0), vec![0, 0])], &[]);
    parse_transaction(&zip248, transaction::Hash([1; 32]), 0).unwrap();

    let zakura = encode_v7_raw(V7_HEADER, ZAKURA_V7_GROUP_ID, &[], &[((0, 0), vec![0, 0])], &[]);
    parse_transaction(&zakura, transaction::Hash([2; 32]), 0).unwrap();

    let bad = encode_v7_raw(V7_HEADER, UNKNOWN_V7_GROUP_ID, &[], &[((0, 0), vec![0, 0])], &[]);
    assert!(matches!(
        parse_transaction(&bad, transaction::Hash([3; 32]), 0),
        Err(TransactionParseError::VersionGroup {
            actual: UNKNOWN_V7_GROUP_ID,
            expected: ZIP248_V7_GROUP_ID
        })
    ));
}

#[test]
fn compact_2_unknown_transparent_bundle_variant() {
    let raw = encode_v7_raw(V7_HEADER, ZIP248_V7_GROUP_ID, &[], &[((0, 1), vec![0, 0])], &[]);
    assert!(matches!(
        parse_transaction(&raw, transaction::Hash([2; 32]), 0),
        Err(TransactionParseError::InvalidV7Bundle { .. })
    ));
    let coinbase = encode_v7_raw(V7_HEADER, ZIP248_V7_GROUP_ID, &[], &[((1, 2), vec![0])], &[]);
    assert!(matches!(
        parse_transaction(&coinbase, transaction::Hash([3; 32]), 0),
        Err(TransactionParseError::InvalidV7Bundle { .. })
    ));
}

#[test]
fn compact_5_pq_only_v7_tx_parses_cleanly_in_shielded_index() {
    let tx = GeneratedV7Tx {
        deltas: vec![((0, 0), -5_000), ((5, 0), -1_000)],
        legacy_inputs: 0,
        legacy_outputs: 0,
        pq_inputs: 1,
        pq_outputs: 1,
        include_coinbase: false,
        sapling_spends: Vec::new(),
        sapling_outputs: Vec::new(),
        orchard_actions: Vec::new(),
        ironwood_actions: Vec::new(),
        include_unknown_bundle: false,
    };
    let (effects, auths) = encode_generated_v7(&tx);
    let raw = encode_v7_raw(V7_HEADER, ZIP248_V7_GROUP_ID, &tx.deltas, &effects, &auths);
    let block = parse_block(&RawIndexBlock {
        height: block::Height(1),
        hash: block::Hash([7; 32]),
        bytes: build_raw_block(&raw),
        txids: vec![transaction::Hash([8; 32])],
    })
    .unwrap();
    // The shielded-only compact index omits transparent-only/PQ-only records; full PQ projection
    // is verified end-to-end at the service layer (`compact_5_pq_only_v7_tx_retained_in_service`).
    assert!(block.transactions.is_empty());
}
