//! Property-based conformance tests for ZIP 316 Revision 2 PQ lookup addresses in
//! `ztreamer-backend` (`addr-1..8`, `cap-6`, `cap-7`, `utxo-5`, `utxo-6`, `parity-4`).

use std::{collections::HashSet, env};

use blake2b_simd::{OUTBYTES, Params as Blake2bParams};
use proptest::{
    collection::vec,
    prop_assert_eq, prop_oneof, proptest,
    strategy::{Just, Strategy},
    test_runner::Config as ProptestConfig,
};
use zakura_chain::{parameters::Network, transparent};
use ztreamer_backend::{ParseTransparentAddressError, PqLock, TransparentAddress};

const DEFAULT_ADDR_CASES: u32 = 128;
const BECH32M_CONST: u32 = 0x2bc8_30a3;
const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";

fn proptest_cases(default_cases: u32) -> u32 {
    env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(default_cases)
}

#[derive(Clone, Copy, Debug)]
enum TestNet {
    Mainnet,
    Testnet,
    Regtest,
}

impl TestNet {
    fn network(self) -> Network {
        match self {
            Self::Mainnet => Network::Mainnet,
            Self::Testnet => Network::new_default_testnet(),
            Self::Regtest => Network::new_regtest(Default::default()),
        }
    }

    const fn tu_hrp(self) -> &'static str {
        match self {
            Self::Mainnet => "tu",
            Self::Testnet => "tutest",
            Self::Regtest => "turegtest",
        }
    }

    const fn r0_hrp(self) -> &'static str {
        match self {
            Self::Mainnet => "u",
            Self::Testnet => "utest",
            Self::Regtest => "uregtest",
        }
    }

    const fn other(self) -> Self {
        match self {
            Self::Mainnet => Self::Regtest,
            Self::Testnet => Self::Mainnet,
            Self::Regtest => Self::Testnet,
        }
    }
}

fn arb_net() -> impl Strategy<Value = TestNet> {
    prop_oneof![Just(TestNet::Mainnet), Just(TestNet::Testnet), Just(TestNet::Regtest)]
}

fn arb_commitment() -> impl Strategy<Value = [u8; 32]> {
    proptest::array::uniform32(proptest::num::u8::ANY)
}

fn push_compact_size(out: &mut Vec<u8>, value: u32) {
    match value {
        0..=252 => out.push(value as u8),
        253..=0xffff => {
            out.push(253);
            out.extend_from_slice(&(value as u16).to_le_bytes());
        }
        _ => {
            out.push(254);
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
}

fn xor_in_place(target: &mut [u8], source: &[u8]) {
    for (dst, &src) in target.iter_mut().zip(source) {
        *dst ^= src;
    }
}

fn f4jumble(message: &mut [u8]) {
    let left_len = OUTBYTES.min(message.len() / 2);
    let (left, right) = message.split_at_mut(left_len);
    for round in 0..2u8 {
        for (chunk, chunk_slice) in right.chunks_mut(OUTBYTES).enumerate() {
            let mut personal = *b"UA_F4Jumble_G\0\0\0";
            personal[13] = round;
            let [lo, hi] = (chunk as u16).to_le_bytes();
            personal[14] = lo;
            personal[15] = hi;
            let h = Blake2bParams::new().hash_length(OUTBYTES).personal(&personal).hash(left);
            xor_in_place(chunk_slice, h.as_bytes());
        }
        let mut personal = *b"UA_F4Jumble_H\0\0\0";
        personal[13] = round;
        let h = Blake2bParams::new().hash_length(left.len()).personal(&personal).hash(right);
        xor_in_place(left, h.as_bytes());
    }
}

fn polymod(values: impl IntoIterator<Item = u8>) -> u32 {
    const GEN: [u32; 5] = [0x3b6a_57b2, 0x2650_8e6d, 0x1ea1_19fa, 0x3d42_33dd, 0x2a14_62b3];
    values.into_iter().fold(1u32, |chk, v| {
        let top = chk >> 25;
        let shifted = ((chk & 0x01ff_ffff) << 5) ^ u32::from(v);
        GEN.iter()
            .enumerate()
            .fold(shifted, |acc, (i, &g)| if (top >> i) & 1 != 0 { acc ^ g } else { acc })
    })
}

fn encode_bech32m_words(hrp: &str, words: &[u8]) -> String {
    let chk = polymod(
        hrp.bytes()
            .map(|b| b >> 5)
            .chain(std::iter::once(0))
            .chain(hrp.bytes().map(|b| b & 0x1f))
            .chain(words.iter().copied())
            .chain(std::iter::repeat_n(0, 6)),
    ) ^ BECH32M_CONST;
    let mut out = String::with_capacity(hrp.len() + 1 + words.len() + 6);
    out.push_str(hrp);
    out.push('1');
    for v in words.iter().copied().chain((0..6).map(|i| ((chk >> (5 * (5 - i))) & 0x1f) as u8)) {
        out.push(CHARSET[usize::from(v)] as char);
    }
    out
}

fn to_5bit_words(bytes: &[u8], set_nonzero_padding: bool, extra_zero_group: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(((acc >> bits) & 0x1f) as u8);
        }
    }
    if bits > 0 {
        let mut last = ((acc << (5 - bits)) & 0x1f) as u8;
        if set_nonzero_padding {
            last |= 1;
        }
        out.push(last);
    }
    if extra_zero_group {
        out.push(0);
    }
    out
}

fn encode_ua_bytes(hrp: &str, items: &[(u32, &[u8])]) -> Vec<u8> {
    let mut raw = Vec::new();
    for &(typecode, val) in items {
        push_compact_size(&mut raw, typecode);
        push_compact_size(&mut raw, val.len() as u32);
        raw.extend_from_slice(val);
    }
    let mut pad = [0u8; 16];
    pad[..hrp.len()].copy_from_slice(hrp.as_bytes());
    raw.extend_from_slice(&pad);
    f4jumble(&mut raw);
    raw
}

fn encode_ua(hrp: &str, items: &[(u32, &[u8])]) -> String {
    encode_bech32m_words(hrp, &to_5bit_words(&encode_ua_bytes(hrp, items), false, false))
}

#[derive(Clone, Debug)]
enum InvalidUaKind {
    MixedCase,
    NonZeroPaddingBit,
    ExtraZeroFiveBitGroup,
    Over256Chars,
    WrongHrpPadding,
    TooShortContainer,
    WrongPqLength(usize),
    CompanionOrchard,
    CompanionLegacyP2pkh,
    CompanionSapling,
    DuplicatePqReceiver,
    MustUnderstandMetadata(u32),
    DuplicateMetadata,
    UnsortedItems,
    NonMinimalCompactSize,
    Revision0Hrp,
    LegacyTpqPrefix,
}

fn arb_invalid_ua_kind() -> impl Strategy<Value = InvalidUaKind> {
    prop_oneof![
        Just(InvalidUaKind::MixedCase),
        Just(InvalidUaKind::NonZeroPaddingBit),
        Just(InvalidUaKind::ExtraZeroFiveBitGroup),
        Just(InvalidUaKind::Over256Chars),
        Just(InvalidUaKind::WrongHrpPadding),
        Just(InvalidUaKind::TooShortContainer),
        prop_oneof![Just(0usize), Just(1), Just(32), Just(34), Just(66)]
            .prop_map(InvalidUaKind::WrongPqLength),
        Just(InvalidUaKind::CompanionOrchard),
        Just(InvalidUaKind::CompanionLegacyP2pkh),
        Just(InvalidUaKind::CompanionSapling),
        Just(InvalidUaKind::DuplicatePqReceiver),
        (0xE2u32..=0xFCu32).prop_map(InvalidUaKind::MustUnderstandMetadata),
        Just(InvalidUaKind::DuplicateMetadata),
        Just(InvalidUaKind::UnsortedItems),
        Just(InvalidUaKind::NonMinimalCompactSize),
        Just(InvalidUaKind::Revision0Hrp),
        Just(InvalidUaKind::LegacyTpqPrefix),
    ]
}

fn assert_pq_roundtrip_and_canonical(
    net: TestNet,
    commitment: [u8; 32],
    expiry_height: Option<u32>,
    expiry_time: Option<u64>,
    should_understand: Option<(u32, Vec<u8>)>,
    uppercase: bool,
    force_echo_input: bool,
) {
    let network = net.network();
    let hrp = net.tu_hrp();
    let lock = PqLock::new(0, 1, commitment).unwrap();
    let canonical = TransparentAddress::pq(&network, lock).to_string();
    let zakura_lock =
        transparent::PqLock { parameters: transparent::PqParameters::Bonsai, commitment };
    assert_eq!(canonical, transparent::PqAddress::new(network.kind(), zakura_lock).to_string());

    let mut receiver = [0u8; 33];
    receiver[0] = 1;
    receiver[1..].copy_from_slice(&commitment);
    let mut items: Vec<(u32, Vec<u8>)> = vec![(0x04, receiver.to_vec())];
    if let Some((tc, val)) = should_understand {
        items.push((tc, val));
    }
    if let Some(h) = expiry_height {
        items.push((0xE0, h.to_le_bytes().to_vec()));
    }
    if let Some(t) = expiry_time {
        items.push((0xE1, t.to_le_bytes().to_vec()));
    }
    items.sort_by_key(|(tc, _)| *tc);
    let item_refs: Vec<(u32, &[u8])> = items.iter().map(|(tc, v)| (*tc, v.as_slice())).collect();
    let mut encoded = encode_ua(hrp, &item_refs);
    if encoded.len() > 256 {
        return;
    }
    if uppercase {
        encoded = encoded.to_ascii_uppercase();
    }

    let parsed = TransparentAddress::parse(&encoded, &network).expect("valid PQ UA must parse");
    assert!(parsed.is_pq());
    assert_eq!(parsed.pq_lock(), Some(lock));
    if force_echo_input {
        assert_eq!(parsed.to_string(), encoded);
    } else {
        assert_eq!(parsed.to_string(), canonical);
    }

    let bare_parsed = TransparentAddress::parse(&canonical, &network).unwrap();
    assert_eq!(HashSet::from([parsed, bare_parsed]).len(), 1);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(proptest_cases(DEFAULT_ADDR_CASES)))]

    /// `addr-2`, `addr-3`, `addr-5`, `addr-7`, `addr-8`, `utxo-5`, `parity-4`: valid Revision 2
    /// `tu`/`tutest`/`turegtest` UAs (with optional expiry/SHOULD-understand metadata and uppercase)
    /// decode to `PqLock`, match Zakura's `PqAddress`, and canonicalize idempotently.
    #[test]
    fn addr_pq_ua_roundtrip_canonicalization_and_dedup(
        net in arb_net(),
        commitment in arb_commitment(),
        expiry_height in proptest::option::of(proptest::num::u32::ANY),
        expiry_time in proptest::option::of(proptest::num::u64::ANY),
        should_understand_tc in proptest::option::of((0xC0u32..=0xDFu32, vec(proptest::num::u8::ANY, 0..=8))),
        uppercase in proptest::bool::ANY,
    ) {
        let _init_guard = zakura_test::init();
        assert_pq_roundtrip_and_canonical(
            net,
            commitment,
            expiry_height,
            expiry_time,
            should_understand_tc,
            uppercase,
            false,
        );
    }

    /// `addr-1..7`, `cap-6`, `cap-7`, `utxo-6`: wrong-network HRPs return `WrongNetwork`, and all
    /// malformed/disallowed Revision 2, padding, TLV, companion-receiver, and MUST-understand
    /// encodings return `Invalid`.
    #[test]
    fn addr_invalid_and_wrong_network_pq_uas_rejected(
        net in arb_net(),
        commitment in arb_commitment(),
        kind in arb_invalid_ua_kind(),
    ) {
        let _init_guard = zakura_test::init();
        let network = net.network();
        let hrp = net.tu_hrp();
        let mut receiver = [0u8; 33];
        receiver[0] = 1;
        receiver[1..].copy_from_slice(&commitment);

        let canonical = encode_ua(hrp, &[(0x04, &receiver)]);
        let wrong_net = TransparentAddress::parse(&canonical, &net.other().network());
        prop_assert_eq!(wrong_net, Err(ParseTransparentAddressError::WrongNetwork { hrp: hrp.into() }));

        let bad = match kind {
            InvalidUaKind::MixedCase => {
                let mut bytes = canonical.into_bytes();
                bytes[0] = bytes[0].to_ascii_uppercase();
                String::from_utf8(bytes).unwrap()
            }
            InvalidUaKind::NonZeroPaddingBit => {
                // Length 51 bytes = 408 bits -> 82 * 5 = 410 bits -> 2 padding bits.
                let raw = encode_ua_bytes(hrp, &[(0x04, &receiver)]);
                encode_bech32m_words(hrp, &to_5bit_words(&raw, true, false))
            }
            InvalidUaKind::ExtraZeroFiveBitGroup => {
                let raw = encode_ua_bytes(hrp, &[(0x04, &receiver)]);
                encode_bech32m_words(hrp, &to_5bit_words(&raw, false, true))
            }
            InvalidUaKind::Over256Chars => {
                encode_ua(hrp, &[(0x04, &receiver), (0xC0, &[0xaa; 130])])
            }
            InvalidUaKind::WrongHrpPadding => {
                let mut raw = Vec::new();
                push_compact_size(&mut raw, 0x04);
                push_compact_size(&mut raw, 33);
                raw.extend_from_slice(&receiver);
                raw.extend_from_slice(&[0xffu8; 16]);
                f4jumble(&mut raw);
                encode_bech32m_words(hrp, &to_5bit_words(&raw, false, false))
            }
            InvalidUaKind::TooShortContainer => encode_ua(hrp, &[(0x04, &[1u8; 10])]),
            InvalidUaKind::WrongPqLength(len) => {
                let data = vec![1u8; len];
                encode_ua(hrp, &[(0x04, &data)])
            }
            InvalidUaKind::CompanionOrchard => {
                encode_ua(hrp, &[(0x03, &[0x22; 43]), (0x04, &receiver)])
            }
            InvalidUaKind::CompanionLegacyP2pkh => {
                encode_ua(hrp, &[(0x00, &[0x11; 20]), (0x04, &receiver)])
            }
            InvalidUaKind::CompanionSapling => {
                encode_ua(hrp, &[(0x02, &[0x33; 43]), (0x04, &receiver)])
            }
            InvalidUaKind::DuplicatePqReceiver => {
                let mut r2 = receiver;
                r2[1] ^= 0x01;
                let mut raw = Vec::new();
                for r in [&receiver[..], &r2[..]] {
                    raw.push(0x04);
                    raw.push(33);
                    raw.extend_from_slice(r);
                }
                let mut pad = [0u8; 16];
                pad[..hrp.len()].copy_from_slice(hrp.as_bytes());
                raw.extend_from_slice(&pad);
                f4jumble(&mut raw);
                encode_bech32m_words(hrp, &to_5bit_words(&raw, false, false))
            }
            InvalidUaKind::MustUnderstandMetadata(tc) => {
                encode_ua(hrp, &[(0x04, &receiver), (tc, &[0x00])])
            }
            InvalidUaKind::DuplicateMetadata => {
                let mut raw = Vec::new();
                for (tc, val) in [(0x04u32, &receiver[..]), (0xC0, &[1u8]), (0xC0, &[2u8])] {
                    push_compact_size(&mut raw, tc);
                    push_compact_size(&mut raw, val.len() as u32);
                    raw.extend_from_slice(val);
                }
                let mut pad = [0u8; 16];
                pad[..hrp.len()].copy_from_slice(hrp.as_bytes());
                raw.extend_from_slice(&pad);
                f4jumble(&mut raw);
                encode_bech32m_words(hrp, &to_5bit_words(&raw, false, false))
            }
            InvalidUaKind::UnsortedItems => {
                let mut raw = Vec::new();
                for (tc, val) in [(0xE0u32, &[1u8, 0, 0, 0][..]), (0x04, &receiver[..])] {
                    push_compact_size(&mut raw, tc);
                    push_compact_size(&mut raw, val.len() as u32);
                    raw.extend_from_slice(val);
                }
                let mut pad = [0u8; 16];
                pad[..hrp.len()].copy_from_slice(hrp.as_bytes());
                raw.extend_from_slice(&pad);
                f4jumble(&mut raw);
                encode_bech32m_words(hrp, &to_5bit_words(&raw, false, false))
            }
            InvalidUaKind::NonMinimalCompactSize => {
                let mut raw = vec![253, 0x04, 0x00, 33];
                raw.extend_from_slice(&receiver);
                let mut pad = [0u8; 16];
                pad[..hrp.len()].copy_from_slice(hrp.as_bytes());
                raw.extend_from_slice(&pad);
                f4jumble(&mut raw);
                encode_bech32m_words(hrp, &to_5bit_words(&raw, false, false))
            }
            InvalidUaKind::Revision0Hrp => encode_ua(net.r0_hrp(), &[(0x04, &receiver)]),
            InvalidUaKind::LegacyTpqPrefix => {
                let mut bytes = vec![0u8, 1u8];
                bytes.extend_from_slice(&commitment);
                encode_bech32m_words("tpq", &to_5bit_words(&bytes, false, false))
            }
        };

        prop_assert_eq!(TransparentAddress::parse(&bad, &network), Err(ParseTransparentAddressError::Invalid));
    }
}

#[test]
#[should_panic]
fn negative_control_catches_non_canonical_expiry_echo() {
    assert_pq_roundtrip_and_canonical(
        TestNet::Regtest,
        [0x22; 32],
        Some(16),
        None,
        None,
        false,
        true,
    );
}

#[test]
fn addr_5_unknown_format0_scheme_retained() {
    let mut receiver = [0u8; 33];
    receiver[0] = 0x7f;
    receiver[1..].copy_from_slice(&[0x44; 32]);
    let addr = encode_ua("tu", &[(0x04, &receiver)]);
    let parsed = TransparentAddress::parse(&addr, &Network::Mainnet).unwrap();
    assert_eq!(parsed.pq_lock().map(|l| l.scheme), Some(0x7f));
    assert_eq!(parsed.to_string(), addr);
}

#[test]
fn utxo_6_wrong_network_legacy_taddr_rejected() {
    let mainnet_taddr = "t1Hsc1LR8yKnbbe3twRp88p6vFfC5t7DLbs";
    assert!(
        TransparentAddress::parse(mainnet_taddr, &Network::new_regtest(Default::default()))
            .is_err()
    );
    assert!(TransparentAddress::parse(mainnet_taddr, &Network::new_default_testnet()).is_err());
    assert!(TransparentAddress::parse(mainnet_taddr, &Network::Mainnet).is_ok());

    let testnet_taddr = zakura_chain::transparent::Address::from_pub_key_hash(
        Network::new_default_testnet().t_addr_kind(),
        [0x19; 20],
    )
    .to_string();
    assert!(TransparentAddress::parse(&testnet_taddr, &Network::Mainnet).is_err());
    assert!(
        TransparentAddress::parse(&testnet_taddr, &Network::new_regtest(Default::default()))
            .is_ok()
    );
    assert!(TransparentAddress::parse(&testnet_taddr, &Network::new_default_testnet()).is_ok());
}
