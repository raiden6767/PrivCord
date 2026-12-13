//! Signed updates, with a way back.
//!
//! A release is a set of program files and a **manifest** (the build number and the SHA-256 and size of each file) signed with the
//! project's release key. `privcord-server update` fetches the manifest and its signature, checks the signature against the public
//! keys written into this program (`update_keys.txt`), checks the file for this platform against the manifest, keeps the program
//! now running as `privcord-server.prev`, and puts the new one in its place. `privcord-server rollback` puts the old one back.
//! Nothing updates by itself: the program only tells you (if you turn checking on) that a newer build exists.
//!
//! The first install cannot be checked this way (there is no key yet to check against): it relies on the HTTPS of the place it
//! was downloaded from, and its SHA-256 can be compared with the one on the release page.

use crate::nostr::event::{hex, unhex};
use k256::schnorr::{Signature, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Public release keys, one per line (`#` starts a comment). Empty in a build from source.
const KEYS_FILE: &str = include_str!("update_keys.txt");
/// Where releases are published, unless `--base` or `PRIVCORD_UPDATE_BASE` says otherwise.
pub const DEFAULT_BASE: &str = "https://github.com/raiden6767/PrivCord/releases/download/Server";
const MANIFEST: &str = "server-manifest.json";
const MAX_PROGRAM: usize = 80 * 1024 * 1024;

/// The build number of this program (set by the release workflow; 0 for a build from source).
pub fn build_number() -> u64 {
    option_env!("PRIVCORD_BUILD")
        .and_then(|b| b.parse().ok())
        .unwrap_or(0)
}

/// The name a release file for this machine carries.
pub fn platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("macos", "aarch64") => "macos-arm64",
        ("windows", "x86_64") => "windows-x86_64",
        _ => "unsupported",
    }
}

/// The release keys this program trusts: those written into it, and `PRIVCORD_UPDATE_KEY` (for a build you made yourself).
pub fn release_keys() -> Vec<String> {
    let mut keys: Vec<String> = KEYS_FILE
        .lines()
        .map(str::trim)
        .filter(|l| l.len() == 64 && l.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_lowercase)
        .collect();
    if let Ok(k) = std::env::var("PRIVCORD_UPDATE_KEY") {
        let k = k.trim().to_lowercase();
        if k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()) {
            keys.push(k);
        }
    }
    keys
}

fn digest(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"privcord-release-v1");
    h.update([0u8]);
    h.update(Sha256::digest(data));
    h.finalize().into()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

/// A new release key: the secret (64 hexadecimal characters) and the public key to write into `update_keys.txt`.
pub fn make_release_key() -> (String, String) {
    loop {
        let mut secret = [0u8; 32];
        crate::fsutil::random(&mut secret);
        if let Ok(k) = SigningKey::from_bytes(&k256::FieldBytes::from(secret)) {
            return (hex(&secret), hex(&k.verifying_key().to_bytes()));
        }
    }
}

/// Signs `data` (the exact bytes of a manifest).
pub fn sign(secret_hex: &str, data: &[u8]) -> Result<String, String> {
    let secret = unhex::<32>(secret_hex.trim())
        .ok_or("the release key must be 64 hexadecimal characters")?;
    let key = SigningKey::from_bytes(&k256::FieldBytes::from(secret))
        .map_err(|_| "that is not a valid key".to_owned())?;
    let mut aux = [0u8; 32];
    crate::fsutil::random(&mut aux);
    key.sign_raw(&digest(data), &aux)
        .map(|s| hex(&s.to_bytes()))
        .map_err(|_| "signing failed".to_owned())
}

/// Is `sig` a signature of `data` by one of `keys`?
pub fn verify(keys: &[String], data: &[u8], sig: &str) -> bool {
    let Some(sig) = unhex::<64>(sig.trim()) else {
        return false;
    };
    let Ok(sig) = Signature::try_from(sig.as_slice()) else {
        return false;
    };
    let msg = digest(data);
    keys.iter().any(|k| {
        unhex::<32>(k)
            .and_then(|p| VerifyingKey::from_bytes(&k256::FieldBytes::from(p)).ok())
            .is_some_and(|v| v.verify_raw(&msg, &sig).is_ok())
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub build: u64,
    pub version: String,
    pub files: BTreeMap<String, FileInfo>,
}

/// The manifest for the `privcord-server-*` program files in `dir`.
pub fn make_manifest(dir: &Path, build: u64) -> Result<Manifest, String> {
    let mut files = BTreeMap::new();
    for e in std::fs::read_dir(dir).map_err(|e| format!("could not read {}: {e}", dir.display()))? {
        let e = e.map_err(|e| e.to_string())?;
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("privcord-server-")
            || name.ends_with(".sig")
            || name.ends_with(".txt")
            || name.ends_with(".json")
        {
            continue;
        }
        let data = std::fs::read(e.path()).map_err(|e| format!("could not read {name}: {e}"))?;
        files.insert(
            name,
            FileInfo {
                sha256: sha256_hex(&data),
                size: data.len() as u64,
            },
        );
    }
    if files.is_empty() {
        return Err(format!(
            "no privcord-server-* program files in {}",
            dir.display()
        ));
    }
    Ok(Manifest {
        build,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        files,
    })
}

/// What is out there, checked.
#[derive(Debug, Clone)]
pub struct Latest {
    pub manifest: Manifest,
    pub newer: bool,
}

fn name_for(platform: &str) -> String {
    if platform.starts_with("windows") {
        format!("privcord-server-{platform}.exe")
    } else {
        format!("privcord-server-{platform}")
    }
}

/// Fetches the manifest and checks its signature. A manifest nobody we trust signed is refused, and so is the lack of any key.
pub async fn check(base: &str, keys: &[String], current_build: u64) -> Result<Latest, String> {
    if keys.is_empty() {
        return Err("this program has no release key written into it (a build from source), so it cannot tell a real update from a fake one. Set PRIVCORD_UPDATE_KEY to the release public key to use `update`".into());
    }
    let base = base.trim_end_matches('/');
    let manifest = crate::peers::get(&format!("{base}/{MANIFEST}")).await?;
    let sig = crate::peers::get(&format!("{base}/{MANIFEST}.sig")).await?;
    if !verify(keys, &manifest, &String::from_utf8_lossy(&sig)) {
        return Err("the update's signature is not valid: it was not made with the release key. Nothing was changed".into());
    }
    let m: Manifest = serde_json::from_slice(&manifest)
        .map_err(|_| "the update's manifest is not understood".to_owned())?;
    Ok(Latest {
        newer: m.build > current_build,
        manifest: m,
    })
}

fn beside(exe: &Path, suffix: &str) -> PathBuf {
    let mut n = exe.as_os_str().to_owned();
    n.push(suffix);
    PathBuf::from(n)
}

/// Downloads the program for `platform`, checks it against the signed manifest, and swaps it in for `exe`, keeping the old one.
pub async fn apply(
    exe: &Path,
    base: &str,
    keys: &[String],
    current_build: u64,
    platform: &str,
    force: bool,
) -> Result<Manifest, String> {
    let latest = check(base, keys, current_build).await?;
    if !latest.newer && !force {
        return Err(format!(
            "this program (build {current_build}) is already the newest (build {}). Use --force to install it again",
            latest.manifest.build
        ));
    }
    if latest.manifest.build < current_build && !force {
        return Err("the release is older than this program: refusing to go back (use rollback, or --force)".into());
    }
    let name = name_for(platform);
    let info = latest
        .manifest
        .files
        .get(&name)
        .ok_or_else(|| format!("this release has no program for {platform}"))?;
    if info.size as usize > MAX_PROGRAM {
        return Err("the program in the release is too big".into());
    }
    let base = base.trim_end_matches('/');
    let data = crate::peers::fetch(
        &format!("{base}/{name}"),
        MAX_PROGRAM,
        Duration::from_secs(300),
    )
    .await?;
    if data.len() as u64 != info.size || sha256_hex(&data) != info.sha256 {
        return Err(
            "the downloaded program does not match the signed manifest. Nothing was changed".into(),
        );
    }
    install(exe, &data)?;
    Ok(latest.manifest)
}

/// Puts `data` in place of `exe`, keeping the old one beside it as `.prev`. If anything fails the old program stays.
pub fn install(exe: &Path, data: &[u8]) -> Result<(), String> {
    let new = beside(exe, ".new");
    let prev = beside(exe, ".prev");
    // Synced before the renames: after a power cut the program must be the whole new one or the old one, never empty.
    let written = std::fs::File::create(&new).and_then(|mut f| {
        use std::io::Write;
        f.write_all(data)?;
        f.sync_all()
    });
    written.map_err(|e| {
        format!(
            "could not write {}: {e} (run it as the user that owns the program)",
            new.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_file(&prev);
    std::fs::rename(exe, &prev).map_err(|e| {
        let _ = std::fs::remove_file(&new);
        format!("could not keep the old program: {e}")
    })?;
    if let Err(e) = std::fs::rename(&new, exe) {
        // Put the old one back: a failed update must leave a working program.
        let _ = std::fs::rename(&prev, exe);
        let _ = std::fs::remove_file(&new);
        return Err(format!(
            "could not put the new program in place: {e}; the old one is back"
        ));
    }
    crate::fsutil::sync_dir(exe.parent());
    Ok(())
}

/// Swaps the program with the one kept before. Doing it twice goes forward again.
pub fn rollback(exe: &Path) -> Result<(), String> {
    let prev = beside(exe, ".prev");
    let undo = beside(exe, ".undo");
    if !prev.exists() {
        return Err(
            "there is no earlier program kept beside this one: nothing to go back to".into(),
        );
    }
    let _ = std::fs::remove_file(&undo);
    std::fs::rename(exe, &undo).map_err(|e| format!("could not move the current program: {e}"))?;
    if let Err(e) = std::fs::rename(&prev, exe) {
        let _ = std::fs::rename(&undo, exe);
        return Err(format!(
            "could not put the earlier program back: {e}; nothing changed"
        ));
    }
    let _ = std::fs::rename(&undo, &prev);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn a_signature_is_good_only_for_its_bytes_and_its_key() {
        let (secret, public) = make_release_key();
        let (_, other) = make_release_key();
        let sig = sign(&secret, b"manifest").unwrap();
        assert!(verify(std::slice::from_ref(&public), b"manifest", &sig));
        assert!(!verify(std::slice::from_ref(&public), b"manifest!", &sig));
        assert!(!verify(&[other], b"manifest", &sig));
        assert!(!verify(&[], b"manifest", &sig));
        assert!(!verify(&[public], b"manifest", "nothex"));
        assert!(sign("short", b"x").is_err());
    }

    #[test]
    fn the_manifest_lists_the_programs_with_their_hashes() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("privcord-server-linux-x86_64"), b"program").unwrap();
        std::fs::write(d.path().join("privcord-server-linux-x86_64.sig"), b"x").unwrap();
        std::fs::write(d.path().join("SHA256-linux.txt"), b"x").unwrap();
        let m = make_manifest(d.path(), 7).unwrap();
        assert_eq!(m.build, 7);
        assert_eq!(m.files.len(), 1);
        assert_eq!(
            m.files["privcord-server-linux-x86_64"].sha256,
            sha256_hex(b"program")
        );
        assert!(make_manifest(&d.path().join("nowhere"), 1).is_err());
    }

    #[test]
    fn installing_keeps_the_old_program_and_rollback_swaps_back_and_forth() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("privcord-server");
        std::fs::write(&exe, b"old").unwrap();
        install(&exe, b"new").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        assert_eq!(std::fs::read(beside(&exe, ".prev")).unwrap(), b"old");
        rollback(&exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        rollback(&exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        let lone = d.path().join("alone");
        std::fs::write(&lone, b"x").unwrap();
        assert!(rollback(&lone).is_err());
    }

    /// A tiny web server holding `files`.
    async fn serve(files: BTreeMap<String, Vec<u8>>) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = l.accept().await else {
                    return;
                };
                let files = files.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = req
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .trim_start_matches('/')
                        .to_owned();
                    let resp = match files.get(&path) {
                        Some(b) => {
                            let mut r = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).into_bytes();
                            r.extend_from_slice(b);
                            r
                        }
                        None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
                    };
                    let _ = s.write_all(&resp).await;
                });
            }
        });
        format!("http://{addr}")
    }

    fn release(
        secret: &str,
        build: u64,
        program: &[u8],
        tamper: bool,
    ) -> BTreeMap<String, Vec<u8>> {
        let d = tempfile::tempdir().unwrap();
        let name = name_for("linux-x86_64");
        std::fs::write(d.path().join(&name), program).unwrap();
        let m = serde_json::to_vec(&make_manifest(d.path(), build).unwrap()).unwrap();
        let sig = sign(secret, &m).unwrap();
        let mut files = BTreeMap::new();
        files.insert(MANIFEST.to_owned(), m);
        files.insert(format!("{MANIFEST}.sig"), sig.into_bytes());
        files.insert(
            name,
            if tamper {
                b"EVIL".to_vec()
            } else {
                program.to_vec()
            },
        );
        files
    }

    #[tokio::test]
    async fn an_update_is_checked_downloaded_verified_and_swapped_in() {
        let (secret, public) = make_release_key();
        let base = serve(release(&secret, 5, b"NEW PROGRAM", false)).await;
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("privcord-server");
        std::fs::write(&exe, b"OLD PROGRAM").unwrap();
        let keys = vec![public];
        let latest = check(&base, &keys, 3).await.unwrap();
        assert!(latest.newer);
        let m = apply(&exe, &base, &keys, 3, "linux-x86_64", false)
            .await
            .unwrap();
        assert_eq!(m.build, 5);
        assert_eq!(std::fs::read(&exe).unwrap(), b"NEW PROGRAM");
        assert_eq!(
            std::fs::read(beside(&exe, ".prev")).unwrap(),
            b"OLD PROGRAM"
        );
        // Already current: not installed again without --force.
        assert!(apply(&exe, &base, &keys, 5, "linux-x86_64", false)
            .await
            .is_err());
        // A release older than what is running is refused (a downgrade is a rollback, on purpose).
        assert!(apply(&exe, &base, &keys, 9, "linux-x86_64", false)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_fake_or_altered_update_changes_nothing() {
        let (secret, public) = make_release_key();
        let (attacker_secret, _) = make_release_key();
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("privcord-server");
        std::fs::write(&exe, b"OLD PROGRAM").unwrap();
        let keys = vec![public];
        // Signed by someone else.
        let base = serve(release(&attacker_secret, 5, b"EVIL", false)).await;
        let e = apply(&exe, &base, &keys, 3, "linux-x86_64", false)
            .await
            .unwrap_err();
        assert!(e.contains("signature is not valid"), "{e}");
        // The right signature, but the program file was swapped on the server.
        let base = serve(release(&secret, 5, b"GOOD", true)).await;
        let e = apply(&exe, &base, &keys, 3, "linux-x86_64", false)
            .await
            .unwrap_err();
        assert!(e.contains("does not match"), "{e}");
        // No key written into this build: no way to tell, so no update.
        let e = check(&base, &[], 3).await.unwrap_err();
        assert!(e.contains("no release key"), "{e}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD PROGRAM");
        assert!(!beside(&exe, ".prev").exists());
    }
}
