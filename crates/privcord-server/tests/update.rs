//! The release tools on the command line: a key pair, a signed manifest, and the refusal to sign what the program would not trust.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_privcord-server"))
}

fn field(out: &str, word: &str) -> String {
    out.lines()
        .find(|l| l.starts_with(word))
        .and_then(|l| l.rsplit(' ').next())
        .unwrap()
        .to_owned()
}

#[test]
fn a_release_is_signed_only_when_the_program_would_trust_the_key() {
    let keys = tempfile::tempdir().unwrap();
    let make = |name: &str| {
        let file = keys.path().join(name);
        let out = bin()
            .arg("release-key")
            .arg("--out")
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            !text.contains(std::fs::read_to_string(&file).unwrap().trim()),
            "the secret is never printed"
        );
        (
            std::fs::read_to_string(&file).unwrap().trim().to_owned(),
            field(&text, "public"),
        )
    };
    let (secret, public) = make("a.key");
    assert_eq!((secret.len(), public.len()), (64, 64));
    // It will not overwrite an existing key.
    let again = bin()
        .arg("release-key")
        .arg("--out")
        .arg(keys.path().join("a.key"))
        .output()
        .unwrap();
    assert!(!again.status.success());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("privcord-server-linux-x86_64"), b"program").unwrap();
    let sign = |trusted: &str| {
        bin()
            .args(["release-sign", "--dir"])
            .arg(dir.path())
            .args(["--build", "9"])
            .env("RELEASE_SIGNING_KEY", &secret)
            .env("PRIVCORD_UPDATE_KEY", trusted)
            .output()
            .unwrap()
    };
    // A key the program does not trust: refused, nothing written.
    let (_, other) = make("b.key");
    let refused = sign(&other);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("not valid for any key"));
    assert!(!dir.path().join("server-manifest.json").exists());
    // The matching key: signed.
    let ok = sign(&public);
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(dir.path().join("server-manifest.json.sig").exists());
    // Without the secret in the environment: refused.
    let none = bin()
        .args(["release-sign", "--dir"])
        .arg(dir.path())
        .args(["--build", "9"])
        .env_remove("RELEASE_SIGNING_KEY")
        .output()
        .unwrap();
    assert!(!none.status.success());
}

#[test]
fn rollback_with_nothing_kept_says_so_and_changes_nothing() {
    // The test program has no `.prev` beside it.
    let out = bin().arg("rollback").output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("nothing to go back to"));
}
