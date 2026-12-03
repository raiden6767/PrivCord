//! What the relay keeps for people who are offline: an append-only log (`queue.jsonl`), rewritten without what expired now
//! and then. A sender's address is never written here. Only one server may own the folder (a lock file says so).
//!
//! A write that goes wrong is never papered over: if a failed append cannot be cut off again, or the log cannot be
//! reopened after a rewrite, the store stops accepting messages (`healthy()` is false, the relay refuses puts with a
//! storage error) until a rewrite makes it whole again, instead of gluing the next message onto a torn one.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, Seek, SeekFrom, Write};
use std::path::PathBuf;

pub struct Store {
    path: PathBuf,
    file: Option<File>,
    codec: std::sync::Arc<crate::record::Codec>,
    /// Records that could not be trusted when the log was read (skipped).
    corrupt: usize,
    /// Holds the folder for this server alone for as long as the store lives.
    lock: Option<File>,
    /// Acknowledge a message only after the disk has it (slower; survives a power cut).
    durable: bool,
    /// An append or a rewrite went wrong in a way that is not repaired yet: nothing more is accepted.
    broken: bool,
    /// How many times asking the disk to keep what was written failed.
    sync_errors: u64,
}

/// The longest line read from the log; a longer one is not a message of ours.
const MAX_LINE: u64 = 1024 * 1024;

const LABEL: &str = "queue";

/// `(mailbox, id, blob, stored at, expires at)`, in milliseconds.
pub type Held = (String, String, String, i64, i64);

impl Store {
    pub fn open(dir: &std::path::Path) -> Result<Self, String> {
        Self::open_with(dir, std::sync::Arc::new(crate::record::Codec::plain()))
    }

    pub fn open_with(
        dir: &std::path::Path,
        codec: std::sync::Arc<crate::record::Codec>,
    ) -> Result<Self, String> {
        crate::fsutil::create_private_dir(dir)?;
        // One server per folder: two of them appending to and rewriting the same log would corrupt it.
        let lock_path = dir.join("queue.lock");
        let lock = crate::fsutil::open_private_writable(&lock_path)
            .map_err(|e| format!("could not open {}: {e}", lock_path.display()))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(format!(
                    "{} is already in use by another privcord-server (the data folder can have only one)",
                    dir.display()
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!("could not lock {}: {e}", lock_path.display()));
            }
        }
        let path = dir.join("queue.jsonl");
        // Half a line left by a crash is cut off, or the next message would be glued to it and lost.
        crate::fsutil::trim_torn_tail(&path)
            .map_err(|e| format!("could not check {}: {e}", path.display()))?;
        // The start of the log is enough to tell the wrong key (or a missing one) from a healthy file.
        let head = read_head(&path);
        crate::record::check_key(&codec, LABEL, &head, &path.display().to_string())?;
        if !codec.encrypts() && head.lines().any(|l| l.starts_with("e1 ")) {
            return Err(format!(
                "{} is encrypted but no storage key is set (storage.key_file, or the storage.key_env variable)",
                path.display()
            ));
        }
        let file = crate::fsutil::open_private_writable(&path)
            .map_err(|e| format!("could not open {}: {e}", path.display()))?;
        Ok(Self {
            path,
            file: Some(file),
            codec,
            corrupt: 0,
            lock: Some(lock),
            durable: false,
            broken: false,
            sync_errors: 0,
        })
    }

    /// Stops using the folder: what was written is synced and the lock is given up, so the next server (a restart in this
    /// process, or another) can take it even while connections still hold the old relay for a moment.
    pub fn close(&mut self) {
        let _ = self.sync();
        self.file = None;
        self.lock = None;
    }

    /// Acknowledge a stored message only after it has reached the disk.
    pub fn set_durable(&mut self, on: bool) {
        self.durable = on;
    }

    pub fn durable(&self) -> bool {
        self.durable
    }

    /// False after a write failure that has not been repaired (see the module notes).
    pub fn healthy(&self) -> bool {
        !self.broken && self.file.is_some()
    }

    pub fn sync_errors(&self) -> u64 {
        self.sync_errors
    }

    pub(crate) fn snapshot_to(&self, to: &std::path::Path) -> Result<(), String> {
        if !self.healthy() {
            return Err("cannot back up an unavailable message queue".into());
        }
        std::fs::copy(&self.path, to)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// A copy of the log as it is now, named for `why`, for an operator to look at (best effort).
    pub fn keep_copy(&self, why: &str) -> Option<PathBuf> {
        let keep = self.path.with_extension(format!(
            "jsonl.{why}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
        ));
        std::fs::copy(&self.path, &keep).ok().map(|_| keep)
    }

    /// Everything in the log that has not expired and was not deleted. Read line by line (a big log is not held twice).
    pub fn load(&mut self, now: i64) -> Vec<Held> {
        let Ok(file) = File::open(&self.path) else {
            return Vec::new();
        };
        let mut reader = std::io::BufReader::new(file);
        let mut held: Vec<Held> = Vec::new();
        let mut seen: HashMap<(String, String), HashSet<[u8; 32]>> = HashMap::new();
        let mut corrupt = 0usize;
        let mut line = Vec::new();
        loop {
            line.clear();
            match read_line_bounded(&mut reader, &mut line) {
                Ok(Line::End) | Err(_) => break,
                Ok(Line::TooLong) => {
                    corrupt += 1;
                    continue;
                }
                Ok(Line::Text) => {}
            }
            let Ok(text) = std::str::from_utf8(&line) else {
                corrupt += 1;
                continue;
            };
            let text = text.trim_end_matches(['\n', '\r']);
            if text.is_empty() {
                continue;
            }
            let payload = match self.codec.decode(LABEL, text) {
                crate::record::Decoded::Payload(p) => p,
                _ => {
                    corrupt += 1;
                    continue;
                }
            };
            let Ok(r) = serde_json::from_str::<Value>(&payload) else {
                corrupt += 1;
                continue;
            };
            let (Some(mailbox), Some(id)) = (
                r.get("mailbox").and_then(Value::as_str),
                r.get("id").and_then(Value::as_str),
            ) else {
                corrupt += 1;
                continue;
            };
            match r.get("op").and_then(Value::as_str) {
                Some("put") => {
                    let (Some(blob), Some(ts), Some(exp)) = (
                        r.get("blob").and_then(Value::as_str),
                        r.get("ts").and_then(Value::as_i64),
                        r.get("exp").and_then(Value::as_i64),
                    ) else {
                        corrupt += 1;
                        continue;
                    };
                    // A message is told apart by its id and its content: two senders can use the same id.
                    if exp > now
                        && seen
                            .entry((mailbox.to_owned(), id.to_owned()))
                            .or_default()
                            .insert(Sha256::digest(blob.as_bytes()).into())
                    {
                        held.push((mailbox.to_owned(), id.to_owned(), blob.to_owned(), ts, exp));
                    }
                }
                // Older logs: a delete removes what had that id (the relay no longer writes these).
                Some("del") => {
                    seen.remove(&(mailbox.to_owned(), id.to_owned()));
                    held.retain(|h| !(h.0 == mailbox && h.1 == id));
                }
                _ => {}
            }
        }
        self.corrupt = corrupt;
        if corrupt > 0 {
            // Kept as it was, before the next rewrite drops what could not be read.
            let kept = self.keep_copy("damaged").map_or_else(
                || "no copy could be made".to_owned(),
                |p| p.display().to_string(),
            );
            eprintln!(
                "privcord-server: {corrupt} damaged records in {} were skipped (a copy is in {kept})",
                self.path.display(),
            );
        }
        held
    }

    /// How many records could not be trusted when the log was read.
    pub fn corrupt_lines(&self) -> usize {
        self.corrupt
    }

    /// False when it could not be written (the put is then refused: better than a promise that cannot be kept).
    pub fn append_put(&mut self, mailbox: &str, id: &str, blob: &str, ts: i64, exp: i64) -> bool {
        if self.broken {
            return false;
        }
        let mut line = self.codec.encode(
            LABEL,
            &json!({ "op": "put", "mailbox": mailbox, "id": id, "blob": blob, "ts": ts, "exp": exp }).to_string(),
        );
        line.push('\n');
        let Some(f) = self.file.as_mut() else {
            return false;
        };
        // This store owns the directory lock and serializes writes. Seeking rather than opening in append mode lets
        // Windows flush the file and roll back a partial write. After a crash the next start cuts off any torn tail.
        let Ok(before) = f.seek(SeekFrom::End(0)) else {
            return false;
        };
        match f.write_all(line.as_bytes()) {
            Ok(()) => {
                if self.durable && f.sync_data().is_err() {
                    self.sync_errors += 1;
                    // Not on the disk, so not promised: cut it off again.
                    return self.cut_back(before);
                }
                true
            }
            Err(_) => self.cut_back(before),
        }
    }

    /// Removes a part-written or unsynced record. Returns false (the put failed) either way; if the cut itself fails the
    /// store stops accepting anything until a rewrite repairs it.
    fn cut_back(&mut self, before: u64) -> bool {
        let cut_ok = self
            .file
            .as_mut()
            .is_some_and(|f| f.set_len(before).is_ok());
        if !cut_ok {
            self.broken = true;
            eprintln!(
                "privcord-server: a write to {} failed and could not be undone; no more messages are accepted until the \
                 queue is rewritten (restart the server if this stays)",
                self.path.display()
            );
        }
        false
    }

    /// Asks the disk to keep what has been appended so far (called every second or so: a power cut loses at most that).
    /// False when the disk refused; that is counted and shown in the health report.
    pub fn sync(&mut self) -> bool {
        let Some(f) = self.file.as_mut() else {
            return false;
        };
        if f.sync_data().is_ok() {
            true
        } else {
            self.sync_errors += 1;
            false
        }
    }

    /// Rewrites the log to hold exactly `live`. True when the new log is in place (the old one is kept when it is not).
    pub fn rewrite(&mut self, live: &[Held]) -> bool {
        self.rewrite_iter(live)
    }

    pub(crate) fn rewrite_iter<T: std::borrow::Borrow<Held>>(
        &mut self,
        live: impl IntoIterator<Item = T>,
    ) -> bool {
        if self.lock.is_none() {
            return false;
        }
        if crate::fsutil::write_private_atomic_with(&self.path, |out| {
            for entry in live {
                let (mailbox, id, blob, ts, exp) = entry.borrow();
                let line = self.codec.encode(
                    LABEL,
                    &json!({ "op": "put", "mailbox": mailbox, "id": id, "blob": blob, "ts": ts, "exp": exp }).to_string(),
                );
                writeln!(out, "{line}")?;
            }
            Ok(())
        }).is_err() {
            eprintln!("privcord-server: could not compact {}", self.path.display());
            return false;
        }
        // The old handle points at the replaced file: appends must go to the new one, or they vanish at the next start.
        match crate::fsutil::open_private_writable(&self.path) {
            Ok(f) => {
                self.file = Some(f);
                self.broken = false;
                true
            }
            Err(e) => {
                self.file = None;
                self.broken = true;
                eprintln!(
                    "privcord-server: could not reopen {} after compacting it ({e}); no more messages are accepted",
                    self.path.display()
                );
                false
            }
        }
    }
}

/// What reading one line found.
enum Line {
    Text,
    TooLong,
    End,
}

/// Reads one line of at most [`MAX_LINE`] bytes into `buf` (the newline included). A longer line is read through and
/// thrown away, so a hostile or damaged file cannot make the server hold it.
fn read_line_bounded<R: BufRead>(r: &mut R, buf: &mut Vec<u8>) -> std::io::Result<Line> {
    use std::io::Read;
    let n = r.by_ref().take(MAX_LINE + 1).read_until(b'\n', buf)?;
    if n == 0 {
        return Ok(Line::End);
    }
    if buf.len() as u64 > MAX_LINE && buf.last() != Some(&b'\n') {
        let mut sink = Vec::new();
        loop {
            sink.clear();
            let n = r.by_ref().take(MAX_LINE).read_until(b'\n', &mut sink)?;
            if n == 0 || sink.last() == Some(&b'\n') {
                break;
            }
        }
        buf.clear();
        return Ok(Line::TooLong);
    }
    Ok(Line::Text)
}

/// The first part of the log (complete lines only): enough to tell the wrong key from a healthy file.
fn read_head(path: &std::path::Path) -> String {
    use std::io::Read;
    let mut text = String::new();
    if let Ok(f) = File::open(path) {
        let mut bytes = Vec::new();
        let _ = f.take(256 * 1024).read_to_end(&mut bytes);
        if let Some(end) = bytes.iter().rposition(|b| *b == b'\n') {
            bytes.truncate(end + 1);
        }
        text = String::from_utf8_lossy(&bytes).into_owned();
    }
    text
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Store")
    }
}
