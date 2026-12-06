//! Events are checked with libsecp256k1 (fast) while keys and signing use k256. Both implement BIP-340, so they must accept and
//! refuse exactly the same signatures: valid ones, ones with a flipped bit anywhere, and the malformed edge cases.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use k256::schnorr::{Signature, SigningKey, VerifyingKey};

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).unwrap();
    b
}

fn with_k256(pk: &[u8; 32], msg: &[u8; 32], sig: &[u8; 64]) -> bool {
    let Ok(key) = VerifyingKey::from_bytes(&k256::FieldBytes::from(*pk)) else {
        return false;
    };
    let Ok(s) = Signature::try_from(sig.as_slice()) else {
        return false;
    };
    key.verify_raw(msg, &s).is_ok()
}

fn with_secp(pk: &[u8; 32], msg: &[u8; 32], sig: &[u8; 64]) -> bool {
    let Ok(key) = secp256k1::XOnlyPublicKey::from_byte_array(*pk) else {
        return false;
    };
    secp256k1::schnorr::Signature::from_byte_array(*sig)
        .verify(msg, &key)
        .is_ok()
}

#[test]
fn both_libraries_accept_and_refuse_the_same_signatures() {
    let mut accepted = 0;
    let mut refused = 0;
    for _ in 0..60 {
        let sk = loop {
            if let Ok(k) = SigningKey::from_bytes(&k256::FieldBytes::from(random::<32>())) {
                break k;
            }
        };
        let pk: [u8; 32] = sk.verifying_key().to_bytes().into();
        let msg = random::<32>();
        let sig: [u8; 64] = sk.sign_raw(&msg, &random::<32>()).unwrap().to_bytes();
        assert!(with_k256(&pk, &msg, &sig) && with_secp(&pk, &msg, &sig));
        accepted += 1;
        // Every bit of the key, message and signature, flipped one at a time.
        for bit in 0..(32 + 32 + 64) * 8 {
            let (mut p, mut m, mut s) = (pk, msg, sig);
            let (byte, mask) = (bit / 8, 1u8 << (bit % 8));
            match byte {
                0..=31 => p[byte] ^= mask,
                32..=63 => m[byte - 32] ^= mask,
                _ => s[byte - 64] ^= mask,
            }
            let (a, b) = (with_k256(&p, &m, &s), with_secp(&p, &m, &s));
            assert_eq!(a, b, "the libraries disagree after flipping bit {bit}");
            refused += usize::from(!a);
        }
    }
    assert!(accepted == 60 && refused > 60 * 700);
}

#[test]
fn the_malformed_edge_cases_are_refused_by_both() {
    let sk = SigningKey::from_bytes(&k256::FieldBytes::from([7u8; 32])).unwrap();
    let pk: [u8; 32] = sk.verifying_key().to_bytes().into();
    let msg = [9u8; 32];
    let sig: [u8; 64] = sk.sign_raw(&msg, &[1u8; 32]).unwrap().to_bytes();
    let all_ones = [0xffu8; 32];
    let zero = [0u8; 32];
    let mut cases: Vec<([u8; 32], [u8; 64])> = vec![
        (pk, [0u8; 64]), // empty signature
        (zero, sig),     // key of zero
        (all_ones, sig), // key past the field size
    ];
    let mut big_r = sig;
    big_r[..32].copy_from_slice(&all_ones); // r past the field size
    cases.push((pk, big_r));
    let mut big_s = sig;
    big_s[32..].copy_from_slice(&all_ones); // s past the group order
    cases.push((pk, big_s));
    let mut zero_s = sig;
    zero_s[32..].copy_from_slice(&zero);
    cases.push((pk, zero_s));
    for (i, (p, s)) in cases.iter().enumerate() {
        assert!(!with_k256(p, &msg, s), "k256 accepted case {i}");
        assert!(!with_secp(p, &msg, s), "libsecp256k1 accepted case {i}");
    }
}
