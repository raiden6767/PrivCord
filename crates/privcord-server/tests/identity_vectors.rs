//! The apps check a server's identity with the shared crypto crate; this makes sure the server's own code still produces what that
//! code accepts (the same vectors file is checked there).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use privcord_server::identity::{fingerprint, verify_proof};

#[test]
fn the_shared_vectors_are_what_the_servers_code_accepts() {
    let v: serde_json::Value =
        serde_json::from_str(include_str!("../../../docs/server-identity-vectors.json")).unwrap();
    let (key, nonce, sig) = (
        v["valid"]["key"].as_str().unwrap(),
        v["valid"]["nonce"].as_str().unwrap(),
        v["valid"]["sig"].as_str().unwrap(),
    );
    assert!(verify_proof(key, nonce, sig));
    assert_eq!(
        fingerprint(key),
        v["valid"]["fingerprint"].as_str().unwrap()
    );
    assert!(!verify_proof(v["other_key"].as_str().unwrap(), nonce, sig));
}
