//! Files that hold secrets or private data: created readable by this program's user only, from the first byte (not made
//! private afterwards), and replaced atomically.

use std::io::Write;
use std::path::Path;

/// Creates `dir` (and parents) so only this user can enter it. An existing directory that others can enter is tightened
/// to this user only (a data folder made earlier with the default permissions would otherwise stay readable); where that
/// is not possible (a drive that has no Unix permissions) a warning is printed and the server carries on.
pub fn create_private_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        if let Ok(meta) = std::fs::metadata(dir) {
            if meta.permissions().mode() & 0o077 != 0 {
                if let Err(e) =
                    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                {
                    eprintln!(
                        "privcord-server: {} can be entered by other users and could not be made private: {e}",
                        dir.display()
                    );
                }
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))
    }
}

/// Opens (creating if needed) a file for appending, mode 0600 (also when the file already existed with wider permissions).
pub fn open_private_append(path: &Path) -> std::io::Result<std::fs::File> {
    open_private(path, std::fs::OpenOptions::new().create(true).append(true))
}

/// Opens a private file with full write access, without truncating it. Windows needs this access for file locking,
/// flushing and truncating, which an append-only handle does not grant.
pub fn open_private_writable(path: &Path) -> std::io::Result<std::fs::File> {
    open_private(
        path,
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false),
    )
}

pub const DATA_LOCK: &str = ".privcord.lock";

/// Serializes server startup and offline maintenance.
pub fn lock_data_dir(dir: &Path) -> Result<std::fs::File, String> {
    #[cfg(not(windows))]
    {
        // Unix deployments can give the service a writable data directory and a read-only parent.
        create_private_dir(dir)?;
        lock_file(&dir.join(DATA_LOCK)).map_err(|e| format!("{}: {e}", dir.display()))
    }
    #[cfg(windows)]
    {
        let lock = lock_data_dir_for_restore(dir)?;
        create_private_dir(dir)?;
        Ok(lock)
    }
}

/// A sibling lock remains held through both renames. Windows refuses to rename a directory
/// containing an open lock file.
#[cfg(windows)]
pub(crate) fn lock_data_dir_for_restore(dir: &Path) -> Result<std::fs::File, String> {
    let normal = if dir.exists() {
        dir.canonicalize()
    } else {
        std::path::absolute(dir)
    }
    .map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut name = normal
        .file_name()
        .ok_or("choose a server data folder below the filesystem root")?
        .to_os_string();
    name.push(".privcord-lock");
    if let Some(parent) = normal.parent().filter(|parent| !parent.exists()) {
        create_private_dir(parent)?;
    }
    lock_file(&normal.with_file_name(name)).map_err(|e| format!("{}: {e}", dir.display()))
}

/// How long a lock that is held is waited for before it is called "in use". A server that was just stopped (a restart from
/// the panel, a test) has let go of its lock, but a child process started at that very moment (the health page runs `df`)
/// holds a copy of the file until it executes, and a lock lives as long as any copy does. Waiting a moment tells that apart
/// from a second server, which holds it for good.
const LOCK_PATIENCE: std::time::Duration = std::time::Duration::from_millis(1500);

pub(crate) fn lock_file(path: &Path) -> Result<std::fs::File, String> {
    lock_file_waiting(path, LOCK_PATIENCE)
}

pub(crate) fn lock_file_waiting(
    path: &Path,
    patience: std::time::Duration,
) -> Result<std::fs::File, String> {
    let file = open_private_writable(path)
        .map_err(|e| format!("could not open {}: {e}", path.display()))?;
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < patience => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(
                    "already in use by another privcord-server or maintenance command".into(),
                );
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!("could not lock {}: {e}", path.display()));
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod lock_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_lock_let_go_a_moment_later_is_taken_and_one_held_for_good_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.lock");
        let held = lock_file_waiting(&path, Duration::ZERO).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(held);
        });
        assert!(lock_file_waiting(&path, Duration::from_secs(3)).is_ok());
        release.join().unwrap();
        let _second_server = lock_file_waiting(&path, Duration::ZERO);
        let err = lock_file_waiting(&path, Duration::from_millis(100)).unwrap_err();
        assert!(err.contains("already in use"), "{err}");
    }
}

fn open_private(path: &Path, options: &mut std::fs::OpenOptions) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let f = options.open(path)?;
        if f.metadata()?.permissions().mode() & 0o077 != 0 {
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(f)
    }
    #[cfg(not(unix))]
    options.open(path)
}

/// Writes `data` to `path` so that it is never visible half-written or with wide permissions: a private temporary file in
/// the same folder, synced to disk, then renamed over the target.
pub fn write_private_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    write_private_atomic_with(path, |out| out.write_all(data))
}

pub(crate) fn write_private_atomic_with(
    path: &Path,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::io::Result<()>,
) -> Result<(), String> {
    // A name nobody can guess, created only if it does not exist (`create_new` does not follow a link someone left there).
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut salt = [0u8; 8];
    random(&mut salt);
    let tmp = path.with_extension(format!(
        "tmp-{}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        u64::from_le_bytes(salt)
    ));
    let mut o = std::fs::OpenOptions::new();
    o.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let file = o
        .open(&tmp)
        .map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
    let mut f = std::io::BufWriter::new(file);
    let written = write(&mut f)
        .and_then(|()| f.flush())
        .and_then(|()| f.get_ref().sync_all())
        .map_err(|e| format!("could not write {}: {e}", tmp.display()));
    drop(f);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("could not save {}: {e}", path.display()));
    }
    sync_dir(path.parent());
    Ok(())
}

/// Makes a rename or a new file in `dir` survive a power cut: the folder's own entry is synced too. (Best effort: not every
/// system allows opening a folder; Windows keeps it on its own.)
pub fn sync_dir(dir: Option<&Path>) {
    #[cfg(unix)]
    if let Some(d) = dir
        .filter(|d| !d.as_os_str().is_empty())
        .or(Some(Path::new(".")))
    {
        if let Ok(f) = std::fs::File::open(d) {
            let _ = f.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Cuts a log back to its last complete line. A crash in the middle of a write leaves half a line; the next line appended
/// would be glued to it and lost with it. Returns how many bytes were cut.
pub fn trim_torn_tail(path: &Path) -> std::io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let len = f.metadata()?.len();
    if len == 0 {
        return Ok(0);
    }
    f.seek(SeekFrom::Start(len - 1))?;
    let mut last = [0u8; 1];
    f.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(0);
    }
    // Walk back in blocks to the last newline.
    let mut end = len;
    let mut keep = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    while end > 0 {
        let start = end.saturating_sub(buf.len() as u64);
        let n = usize::try_from(end - start).unwrap_or(buf.len());
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(buf.get_mut(..n).unwrap_or(&mut []))?;
        if let Some(i) = buf
            .get(..n)
            .and_then(|b| b.iter().rposition(|c| *c == b'\n'))
        {
            keep = start + i as u64 + 1;
            break;
        }
        end = start;
    }
    f.set_len(keep)?;
    f.sync_all()?;
    Ok(len - keep)
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn private_files_and_folders_are_private_from_the_start() {
        let d = tempfile::tempdir().unwrap();
        let sub = d.path().join("data/inner");
        create_private_dir(&sub).unwrap();
        assert_eq!(
            std::fs::metadata(&sub).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let f = sub.join("secret");
        write_private_atomic(&f, b"one").unwrap();
        write_private_atomic(&f, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "two");
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let log = sub.join("log");
        drop(open_private_append(&log).unwrap());
        assert_eq!(
            std::fs::metadata(&log).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

/// Fills `buf` with random bytes from the operating system. If that ever fails the process stops: a token, a nonce or a
/// secret made of zeros is worse than no server.
pub fn random(buf: &mut [u8]) {
    if getrandom::fill(buf).is_err() {
        eprintln!("the operating system could not supply random bytes; stopping");
        std::process::abort();
    }
}
