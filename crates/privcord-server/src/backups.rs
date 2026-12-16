//! Scheduled backups, to a folder (a USB drive, a second disk, a network share) or to S3-compatible storage the operator chooses.
//!
//! * Every run makes one **encrypted** archive of the data folder (the same format as `privcord-server backup`, restored with
//!   `privcord-server restore`). The passphrase is made by the server, shown once, and kept in `backup-plan.json` so unattended runs
//!   work; that file is never part of a backup, and holds the cloud keys too, so it is private to the server's user.
//! * It is made while the server runs and without stopping it: the event database is written out from one read snapshot into a fresh
//!   database, so the copy is whole as of one moment (and works on Windows, where the file itself is locked); the other files are
//!   small, written whole or appended to, and a half-written last line is dropped when the data is read again.
//! * **Every archive is checked** before it is delivered: it is restored into a scratch folder and the files are counted. A backup
//!   that would not restore is reported as a failure, not delivered as a success.
//! * Delivery goes to every destination; each reports for itself. The oldest archives past `keep` are removed from each destination.
//! * A failed run is tried again after an hour, not after a whole interval, and the panel and the health report show the last result.

use crate::net::{now_ms, App};
use crate::s3;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const PLAN_FILE: &str = "backup-plan.json";
const PREFIX: &str = "privcord-backup-";
const SUFFIX: &str = ".pcb";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dest {
    pub id: String,
    pub name: String,
    /// `folder` or `s3`.
    pub kind: String,
    /// For a folder: where.
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub s3: Option<s3::Target>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestResult {
    pub name: String,
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    /// Seconds since 1970.
    pub at: i64,
    pub ok: bool,
    pub files: u64,
    pub bytes: u64,
    pub message: String,
    pub results: Vec<DestResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    pub enabled: bool,
    pub every_hours: u32,
    pub keep: u32,
    pub passphrase: String,
    pub targets: Vec<Dest>,
    pub last: Option<Run>,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            enabled: false,
            every_hours: 24,
            keep: 7,
            passphrase: String::new(),
            targets: Vec::new(),
            last: None,
        }
    }
}

impl Plan {
    pub fn load(dir: &Path) -> Self {
        std::fs::read_to_string(dir.join(PLAN_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::fsutil::write_private_atomic(&dir.join(PLAN_FILE), text.as_bytes())
    }
}

/// A passphrase for the archives: 26 characters without look-alikes (about 130 bits).
pub fn new_passphrase() -> String {
    const A: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut raw = [0u8; 26];
    crate::fsutil::random(&mut raw);
    let s: String = raw
        .iter()
        .filter_map(|b| A.get(usize::from(*b) % A.len()).copied().map(char::from))
        .collect();
    s.as_bytes()
        .chunks(5)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

pub fn new_id() -> String {
    let mut b = [0u8; 5];
    crate::fsutil::random(&mut b);
    crate::nostr::event::hex(&b)
}

/// `p` with symlinks and short names resolved. A path that does not exist yet is resolved through its nearest existing ancestor, and
/// the rest is appended as it is written.
fn resolve(p: &Path) -> Option<PathBuf> {
    let mut rest = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        if let Ok(mut out) = cur.canonicalize() {
            for part in rest.iter().rev() {
                out.push(part);
            }
            return Some(out);
        }
        rest.push(cur.file_name()?.to_owned());
        cur = cur.parent()?.to_path_buf();
    }
}

/// Checks a folder destination can be written to, by writing and removing a small file. It may not be inside the data folder.
pub fn check_folder(path: &str, data_dir: &Path) -> Result<(), String> {
    if path.trim().is_empty() || path.contains('\0') {
        return Err("give the folder's full path, for example /mnt/usb/privcord".into());
    }
    let p = Path::new(path);
    if !p.is_absolute() {
        return Err("use the full path (it starts with /), so it does not depend on where the server was started".into());
    }
    if p.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(
            "leave out the `..` parts of the path: give the folder's real full path".into(),
        );
    }
    // Compared with both paths resolved (symlinks, short names), also when the folder does not exist yet: a new folder inside the
    // data folder must be recognised as inside it. If either cannot be resolved the answer is no.
    match (resolve(p), resolve(data_dir)) {
        (Some(a), Some(b)) if !a.starts_with(&b) => {}
        (Some(_), Some(_)) => {
            return Err("a backup inside the data folder would be lost with it: choose another disk or folder".into());
        }
        _ => return Err("could not tell where that folder is".into()),
    }
    std::fs::create_dir_all(p).map_err(|e| format!("could not use that folder: {e}"))?;
    let test = p.join(format!(".privcord-write-test-{}", new_id()));
    std::fs::write(&test, b"ok").map_err(|e| format!("cannot write there: {e} (is the drive plugged in, and may the server's user write to it?)"))?;
    let _ = std::fs::remove_file(&test);
    Ok(())
}

#[derive(Debug, Default)]
pub struct State {
    running: AtomicBool,
}

impl State {
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

fn archive_name(now_secs: u64) -> String {
    let (date, _) = crate::health::civil(now_secs);
    let day = now_secs % 86_400;
    format!(
        "{PREFIX}{}-{:02}{:02}{:02}{SUFFIX}",
        date.replace('-', ""),
        day / 3600,
        day % 3600 / 60,
        day % 60
    )
}

fn copy_tree(from: &Path, to: &Path, skip_logs: &[&str]) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for e in std::fs::read_dir(from).map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        let name = e.file_name().to_string_lossy().into_owned();
        // Not part of a backup: the plan (it holds the passphrase and cloud keys), the marker, and these runs' own scratch folders.
        if name == PLAN_FILE
            || name == crate::fsutil::DATA_LOCK
            || name.starts_with(".backup-")
            || name == crate::backup::MARKER
            || skip_logs.contains(&name.as_str())
        {
            continue;
        }
        let ft = e.file_type().map_err(|e| e.to_string())?;
        if ft.is_dir() {
            copy_tree(&e.path(), &to.join(&name), skip_logs)?;
        } else if ft.is_file() {
            std::fs::copy(e.path(), to.join(&name)).map_err(|er| format!("{name}: {er}"))?;
        }
    }
    Ok(())
}

fn count_files(dir: &Path) -> u64 {
    let mut n = 0;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => n += count_files(&e.path()),
                Ok(t) if t.is_file() => n += 1,
                _ => {}
            }
        }
    }
    n
}

struct Scratch(Vec<PathBuf>);
impl Drop for Scratch {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_dir_all(p);
        }
    }
}

/// Removes the scratch folders of a run that was cut short (a crash, a kill, a power cut). Only one run happens at a time and only
/// one server owns the data folder, so none of them is in use. Without this each cut-short run left up to three copies of the
/// data behind for good, and the disk usage shown leaves them out.
fn clear_stale_scratch(data: &Path) {
    let Ok(rd) = std::fs::read_dir(data) else {
        return;
    };
    for e in rd.flatten() {
        if e.file_name().to_string_lossy().starts_with(".backup-")
            && e.file_type().is_ok_and(|t| t.is_dir())
        {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Makes the archive and checks it. Returns (archive path, files, bytes) inside a scratch folder that the caller keeps alive.
fn make_archive(app: &App, pass: &str, name: &str) -> Result<(PathBuf, u64, u64, Scratch), String> {
    let data = &app.cfg.server.data_dir;
    clear_stale_scratch(data);
    let id = new_id();
    let stage = data.join(format!(".backup-stage-{id}"));
    let out_dir = data.join(format!(".backup-out-{id}"));
    let verify = data.join(format!(".backup-verify-{id}"));
    let scratch = Scratch(vec![stage.clone(), out_dir.clone(), verify.clone()]);
    let store = app
        .relay
        .as_ref()
        .and_then(|r| r.nostr())
        .and_then(|n| n.store());
    let mut skip = Vec::new();
    if app.relay.as_ref().is_some_and(|r| r.has_queue_store()) {
        skip.push("queue.jsonl");
    }
    if let Some(store) = store {
        skip.push(if store.is_disk() {
            "nostr-events.redb"
        } else {
            "nostr-events.jsonl"
        });
    }
    copy_tree(data, &stage, &skip)?;
    if let Some(relay) = &app.relay {
        relay.snapshot_queue(&stage.join("queue.jsonl"))?;
    }
    if let Some(s) = store {
        if !s.snapshot_to(&stage.join("nostr-events.redb"))? {
            s.snapshot_log_to(&stage.join("nostr-events.jsonl"))?;
        }
    }
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let archive = out_dir.join(name);
    let made = crate::backup::create_from_snapshot(&stage, None, &archive, Some(pass))?;
    // Is it good? Restore it into a scratch folder and count.
    let (restored, _) = crate::backup::restore_snapshot(
        &archive,
        &verify,
        Some(pass),
        false,
        Default::default(),
        None,
    )
    .map_err(|e| format!("the new backup did not restore, so it was not delivered: {e}"))?;
    if restored.files != made.files || count_files(&verify) < made.files {
        return Err("the new backup did not restore completely, so it was not delivered".into());
    }
    Ok((archive, made.files, made.bytes, scratch))
}

fn prune_folder(dir: &Path, keep: usize) -> Result<(), String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(PREFIX) && n.ends_with(SUFFIX))
        .collect();
    names.sort();
    while names.len() > keep {
        let old = names.remove(0);
        std::fs::remove_file(dir.join(old)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

async fn deliver(d: &Dest, archive: &Path, name: &str, keep: usize) -> Result<String, String> {
    match d.kind.as_str() {
        "folder" => {
            let dir = PathBuf::from(&d.path);
            let (a, n, dir2) = (archive.to_path_buf(), name.to_owned(), dir.clone());
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                std::fs::create_dir_all(&dir2).map_err(|e| e.to_string())?;
                let partial = dir2.join(format!(".{n}.partial"));
                // A copy cut short (a full drive) is removed, or it would keep the drive full and every later run would fail.
                if let Err(e) = std::fs::copy(&a, &partial)
                    .map_err(|e| format!("could not write there: {e}"))
                    .and_then(|_| {
                        std::fs::rename(&partial, dir2.join(&n)).map_err(|e| e.to_string())
                    })
                {
                    let _ = std::fs::remove_file(&partial);
                    return Err(e);
                }
                prune_folder(&dir2, keep)
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok(format!("saved to {}", dir.display()))
        }
        "s3" => {
            let t = d.s3.as_ref().ok_or("no storage settings")?;
            s3::put_file(t, name, archive).await?;
            let mut all = s3::list(t, PREFIX).await?;
            all.retain(|n| n.ends_with(SUFFIX));
            all.sort();
            all.dedup();
            let excess = all.len().saturating_sub(keep);
            for old in all.iter().take(excess) {
                s3::delete(t, old).await?;
            }
            Ok(format!("uploaded to bucket {}", t.bucket))
        }
        _ => Err("unknown kind of destination".into()),
    }
}

/// One backup, now. Only one runs at a time; a second ask while one runs gets `None`.
pub async fn run_now(app: &Arc<App>) -> Option<Run> {
    if app.backups.running.swap(true, Ordering::SeqCst) {
        return None;
    }
    let result = run_inner(app).await;
    app.backups.running.store(false, Ordering::SeqCst);
    Some(result)
}

async fn run_inner(app: &Arc<App>) -> Run {
    let dir = app.cfg.server.data_dir.clone();
    let plan = Plan::load(&dir);
    let now = now_ms() / 1000;
    let fail = |message: String| Run {
        at: now,
        ok: false,
        files: 0,
        bytes: 0,
        message,
        results: Vec::new(),
    };
    let run = if plan.targets.is_empty() {
        fail("no destination is set: add a folder or a storage bucket first".into())
    } else if plan.passphrase.is_empty() {
        fail("no passphrase is set".into())
    } else {
        let name = archive_name(u64::try_from(now).unwrap_or(0));
        let (a, pass) = (app.clone(), plan.passphrase.clone());
        let n2 = name.clone();
        match tokio::task::spawn_blocking(move || make_archive(&a, &pass, &n2)).await {
            Err(e) => fail(e.to_string()),
            Ok(Err(e)) => fail(e),
            Ok(Ok((archive, files, bytes, _scratch))) => {
                let mut results = Vec::new();
                for d in &plan.targets {
                    let r = deliver(d, &archive, &name, plan.keep.max(1) as usize).await;
                    results.push(match r {
                        Ok(m) => DestResult {
                            name: d.name.clone(),
                            ok: true,
                            message: m,
                        },
                        Err(e) => DestResult {
                            name: d.name.clone(),
                            ok: false,
                            message: e,
                        },
                    });
                }
                let ok = results.iter().all(|r| r.ok);
                let any = results.iter().any(|r| r.ok);
                if any {
                    let _ = std::fs::write(dir.join(crate::backup::MARKER), now.to_string());
                }
                let message = if ok {
                    format!("{files} files, {bytes} bytes")
                } else {
                    "some destinations failed".to_owned()
                };
                Run {
                    at: now,
                    ok,
                    files,
                    bytes,
                    message,
                    results,
                }
            }
        }
    };
    let mut plan = Plan::load(&dir);
    plan.last = Some(run.clone());
    if let Err(e) = plan.save(&dir) {
        log::warn!("backup: could not record the result: {e}");
    }
    if !run.ok {
        log::warn!("backup failed: {}", run.message);
    }
    run
}

/// Runs backups on schedule while the server runs: soon after start, then whenever one is due (an hour after a failure).
pub fn keep_backing_up(app: Arc<App>, mut stop: tokio::sync::watch::Receiver<bool>) {
    tokio::spawn(async move {
        let mut wait = Duration::from_secs(120);
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                _ = stop.changed() => return,
            }
            wait = Duration::from_secs(600);
            let plan = Plan::load(&app.cfg.server.data_dir);
            if !plan.enabled {
                continue;
            }
            let now = now_ms() / 1000;
            let due = match &plan.last {
                None => true,
                Some(l) if l.ok => now - l.at >= i64::from(plan.every_hours.max(1)) * 3600,
                Some(l) => now - l.at >= 3600,
            };
            if due {
                let _ = run_now(&app).await;
            }
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn archive_names_sort_by_time() {
        let a = archive_name(1_700_000_000);
        let b = archive_name(1_700_000_060);
        assert!(a < b);
        assert!(a.starts_with(PREFIX) && a.ends_with(SUFFIX));
        assert_eq!(a, "privcord-backup-20231114-221320.pcb");
    }

    #[test]
    fn a_passphrase_is_long_random_and_has_no_lookalikes() {
        let (a, b) = (new_passphrase(), new_passphrase());
        assert_ne!(a, b);
        assert_eq!(a.replace('-', "").len(), 26);
        assert!(!a.contains(['0', 'o', '1', 'l', 'i']));
    }

    #[test]
    fn scratch_left_by_a_cut_short_run_is_removed() {
        let d = tempfile::tempdir().unwrap();
        for n in [".backup-stage-aa", ".backup-out-aa", ".backup-verify-aa"] {
            std::fs::create_dir_all(d.path().join(n).join("sub")).unwrap();
            std::fs::write(d.path().join(n).join("sub/queue.jsonl"), b"x").unwrap();
        }
        std::fs::create_dir_all(d.path().join("keys")).unwrap();
        std::fs::write(d.path().join("queue.jsonl"), b"x").unwrap();
        clear_stale_scratch(d.path());
        let mut left: Vec<String> = std::fs::read_dir(d.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["keys", "queue.jsonl"]);
    }

    #[test]
    fn old_archives_are_removed_but_never_other_files() {
        let d = tempfile::tempdir().unwrap();
        for n in [
            "privcord-backup-20240101-000000.pcb",
            "privcord-backup-20240102-000000.pcb",
            "privcord-backup-20240103-000000.pcb",
            "holiday-photos.zip",
        ] {
            std::fs::write(d.path().join(n), b"x").unwrap();
        }
        prune_folder(d.path(), 2).unwrap();
        let mut left: Vec<String> = std::fs::read_dir(d.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "holiday-photos.zip",
                "privcord-backup-20240102-000000.pcb",
                "privcord-backup-20240103-000000.pcb"
            ]
        );
    }

    #[test]
    fn a_folder_inside_the_data_folder_or_a_relative_one_is_refused() {
        let d = tempfile::tempdir().unwrap();
        assert!(check_folder(d.path().join("inside").to_str().unwrap(), d.path()).is_err());
        assert!(check_folder("relative/path", d.path()).is_err());
        assert!(check_folder("", d.path()).is_err());
        let other = tempfile::tempdir().unwrap();
        assert!(check_folder(other.path().to_str().unwrap(), d.path()).is_ok());
    }

    #[test]
    fn a_new_folder_deep_inside_the_data_folder_is_refused_however_it_is_spelled() {
        let d = tempfile::tempdir().unwrap();
        let deep = d.path().join("a").join("b").join("c");
        assert!(check_folder(deep.to_str().unwrap(), d.path()).is_err());
        assert!(
            !d.path().join("a").exists(),
            "nothing was created while checking"
        );
        let dotdot = format!("{}/x/../y", d.path().display());
        assert!(check_folder(&dotdot, d.path()).is_err(), "`..` is refused");
        // The data folder reached through a link is still the data folder.
        #[cfg(unix)]
        {
            let other = tempfile::tempdir().unwrap();
            let link = other.path().join("link");
            std::os::unix::fs::symlink(d.path(), &link).unwrap();
            assert!(check_folder(link.join("new").to_str().unwrap(), d.path()).is_err());
            assert!(check_folder(link.to_str().unwrap(), d.path()).is_err());
        }
    }

    #[test]
    fn the_plan_is_kept_privately_between_runs() {
        let d = tempfile::tempdir().unwrap();
        let p = Plan {
            enabled: true,
            passphrase: new_passphrase(),
            ..Plan::default()
        };
        p.save(d.path()).unwrap();
        assert_eq!(Plan::load(d.path()), p);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(d.path().join(PLAN_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "only the server's user may read it");
        }
        assert_eq!(Plan::load(&d.path().join("nowhere")), Plan::default());
    }
}
