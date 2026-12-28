//! SQLite storage for the engine.
//!
//! One implementation for every platform; only the database *path* differs (the platform adapter supplies it).
//! Design points, all from the PRD's storage requirements:
//! * every change is a batch applied in one transaction, so a message never exists without its outbox entry;
//! * the schema is versioned with `PRAGMA user_version`; migrations run one transaction each, and an existing
//!   database is copied to `<name>.bak-v<old>` before its first migration, and the copy is deleted once the migrated
//!   database has opened and passed its checks (a copy kept forever would keep messages erased after it was made);
//! * a database written by a newer version is refused, never downgraded or "repaired";
//! * the file is checked with `PRAGMA integrity_check` when opened;
//! * statements are prepared and cached, and one connection is owned for the store's whole life.

use privcord_domain::{
    limits::MAX_STORED_FILE_BYTES,
    message::{ChatMessage, DeliveryState, MessageKind, ReplyRef, TransportKind},
    privacy::ContactTrust,
    ConversationId, GroupId, MessageId, UserId,
};
use privcord_ports::{
    EraseScope, OutboxEntry, Storage, StorageError, StorageOp, StoredContact, StoredFile,
    StoredMessage, StoredMessageMeta, StoredReaction,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::{
    path::Path,
    sync::{Mutex, MutexGuard},
};

/// The newest schema this build understands.
pub const SCHEMA_VERSION: i64 = 8;

// Replace the parent table without cascading deletes in outbox, files and reactions.
const ADD_TERMINAL_DELIVERY_STATES: &str = "CREATE TABLE messages_v8 (
    message_id TEXT PRIMARY KEY NOT NULL,
    conversation TEXT NOT NULL,
    client_message_id TEXT NOT NULL,
    sender_id TEXT NOT NULL,
    text TEXT NOT NULL,
    client_created_at INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('text', 'file')),
    transport TEXT NOT NULL CHECK (transport IN ('p2p', 'relay')),
    delivery_state TEXT NOT NULL CHECK (
        delivery_state IN ('QUEUED', 'SENT', 'DELIVERED', 'READ', 'FAILED', 'EXPIRED', 'CANCELLED')
    ),
    read_at INTEGER,
    reply_id TEXT,
    reply_author TEXT,
    reply_preview TEXT,
    deleted INTEGER NOT NULL DEFAULT 0
);
INSERT INTO messages_v8 (
    message_id, conversation, client_message_id, sender_id, text, client_created_at, kind,
    transport, delivery_state, read_at, reply_id, reply_author, reply_preview, deleted
)
SELECT message_id, conversation, client_message_id, sender_id, text, client_created_at, kind,
    transport, delivery_state, read_at, reply_id, reply_author, reply_preview, deleted
FROM messages;
DROP TABLE messages;
ALTER TABLE messages_v8 RENAME TO messages;
CREATE INDEX idx_messages_conversation ON messages (conversation, client_created_at, message_id);";

/// Each entry takes the database from version `index` to `index + 1`.
const MIGRATIONS: &[&str] = &[
    // 0 -> 1
    "CREATE TABLE contacts (
        uid TEXT PRIMARY KEY NOT NULL,
        card TEXT NOT NULL,
        name TEXT,
        trust TEXT NOT NULL CHECK (trust IN ('verified', 'introduced')),
        checked INTEGER NOT NULL CHECK (checked IN (0, 1)),
        introduced_by TEXT,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE messages (
        message_id TEXT PRIMARY KEY NOT NULL,
        conversation TEXT NOT NULL,
        client_message_id TEXT NOT NULL,
        sender_id TEXT NOT NULL,
        text TEXT NOT NULL,
        client_created_at INTEGER NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('text', 'file')),
        transport TEXT NOT NULL CHECK (transport IN ('p2p', 'relay')),
        delivery_state TEXT NOT NULL CHECK (delivery_state IN ('QUEUED', 'SENT', 'DELIVERED', 'READ', 'FAILED')),
        read_at INTEGER,
        reply_id TEXT,
        reply_author TEXT,
        reply_preview TEXT
    );
    CREATE INDEX idx_messages_conversation ON messages (conversation, client_created_at, message_id);
    CREATE TABLE outbox (
        message_id TEXT NOT NULL REFERENCES messages (message_id) ON DELETE CASCADE,
        recipient TEXT NOT NULL,
        attempts INTEGER NOT NULL,
        next_try_ms INTEGER NOT NULL,
        PRIMARY KEY (message_id, recipient)
    );
    CREATE INDEX idx_outbox_recipient ON outbox (recipient, next_try_ms);
    CREATE TABLE kv (key TEXT PRIMARY KEY NOT NULL, value BLOB NOT NULL);",
    // 1 -> 2: file bytes live beside, not inside, the message rows.
    "CREATE TABLE files (
        message_id TEXT PRIMARY KEY NOT NULL REFERENCES messages (message_id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        mime TEXT NOT NULL,
        bytes BLOB NOT NULL
    );",
    // 2 -> 3: reactions, and the mark for messages deleted for everyone.
    "CREATE TABLE reactions (
        message_id TEXT NOT NULL REFERENCES messages (message_id) ON DELETE CASCADE,
        uid TEXT NOT NULL,
        emoji TEXT NOT NULL,
        PRIMARY KEY (message_id, uid)
    );
    ALTER TABLE messages ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0;",
    // 3 -> 4: a file being received waits here, piece by piece, until it is whole.
    "CREATE TABLE file_parts (
        message_id TEXT PRIMARY KEY NOT NULL,
        bytes BLOB NOT NULL
    );",
    // 4 -> 5: a file kept piece by piece (the bytes of a file being received, and of a stored file that came that way) is
    // rows of one megabyte, so its size is not held down by the size SQLite allows for one value (about 1 GB). A stored
    // file with a `size` has its bytes in `file_chunks`; one without has them in its own row. A file being received is
    // listed in `file_stage` until it is committed with its message, which only moves the listing: nothing is copied.
    "DROP TABLE file_parts;
    CREATE TABLE file_stage (
        message_id TEXT PRIMARY KEY NOT NULL,
        size INTEGER NOT NULL
    );
    CREATE TABLE file_chunks (
        message_id TEXT NOT NULL,
        idx INTEGER NOT NULL,
        bytes BLOB NOT NULL,
        PRIMARY KEY (message_id, idx)
    );
    ALTER TABLE files ADD COLUMN size INTEGER;",
    "ALTER TABLE outbox ADD COLUMN expires_at_ms INTEGER;",
    "ALTER TABLE outbox ADD COLUMN can_cancel_group_send INTEGER NOT NULL DEFAULT 0;",
    ADD_TERMINAL_DELIVERY_STATES,
];

/// Bytes in one row of `file_chunks`.
const CHUNK: u64 = 1 << 20;
/// The biggest stored file that is handed back whole by `file` (a bigger one is read in pieces with `file_read`).
const MAX_WHOLE_READ: u64 = 256 << 20;

pub struct SqliteStorage {
    conn: Mutex<Connection>,
}

impl std::fmt::Debug for SqliteStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SqliteStorage(..)")
    }
}

fn unavailable<E>(_: E) -> StorageError {
    StorageError::Unavailable
}

fn init(
    conn: &Connection,
    migrations: &[&str],
    backup_of: Option<&Path>,
) -> Result<(), StorageError> {
    // Lets `reclaim` give freed pages back to the file system. Only takes effect on a database with no tables yet (a
    // new one); an older database keeps reusing its free pages instead (a full VACUUM at open could need twice the
    // database's size on a nearly full disk and stall the start, so it is not done).
    conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")
        .map_err(unavailable)?;
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(unavailable)?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(unavailable)?;
    // After a checkpoint the write-ahead log is cut back to this size instead of keeping its largest size forever.
    conn.pragma_update(None, "journal_size_limit", WAL_LIMIT)
        .map_err(unavailable)?;
    // Deleted rows are overwritten, not just unlinked, so an erase leaves nothing readable in the free pages.
    conn.pragma_update(None, "secure_delete", true)
        .map_err(unavailable)?;
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(unavailable)?;
    // Failing to run the check (a full disk, a busy or locked file) is not corruption: only a finished check that
    // finds a problem is. The app sets a corrupt database aside and starts a new one, so a passing I/O error must not
    // read as one.
    let check: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(unavailable)?;
    if check != "ok" {
        return Err(StorageError::Corrupt);
    }
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(unavailable)?;
    let target = i64::try_from(migrations.len()).map_err(unavailable)?;
    if version > target {
        return Err(StorageError::NewerVersion);
    }
    if version < target {
        // Keep a copy of a database that already holds data before changing its shape.
        if let (Some(path), true) = (backup_of, version > 0) {
            let name = format!(
                "{}.bak-v{version}",
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("privcord.db")
            );
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
                .map_err(unavailable)?;
            // The copy is a safety net, not a condition: without room for it (or when copying fails part way) the
            // partial copy goes and the migration runs without it (each step is its own transaction anyway).
            let bak = path.with_file_name(name);
            if !has_room(path, file_len(path)) || std::fs::copy(path, &bak).is_err() {
                let _ = std::fs::remove_file(&bak);
            }
        }
        for (i, sql) in migrations
            .iter()
            .enumerate()
            .skip(usize::try_from(version).map_err(unavailable)?)
        {
            migrate(conn, sql, i64::try_from(i + 1).map_err(unavailable)?)?;
        }
    }
    Ok(())
}

fn migrate(conn: &Connection, sql: &str, target: i64) -> Result<(), StorageError> {
    let replaces_parent = sql == ADD_TERMINAL_DELIVERY_STATES;
    if replaces_parent {
        conn.pragma_update(None, "foreign_keys", false)
            .map_err(unavailable)?;
    }
    let result = (|| {
        // One transaction per step: an interrupted migration leaves the previous version intact.
        let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
            .map_err(unavailable)?;
        let current: i64 = tx
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(unavailable)?;
        if current >= target {
            return Ok(());
        }
        tx.execute_batch(sql).map_err(|_| StorageError::Rejected)?;
        if replaces_parent
            && tx
                .prepare("PRAGMA foreign_key_check")
                .and_then(|mut statement| statement.exists([]))
                .map_err(unavailable)?
        {
            return Err(StorageError::Rejected);
        }
        tx.pragma_update(None, "user_version", target)
            .map_err(unavailable)?;
        tx.commit().map_err(unavailable)
    })();
    if replaces_parent {
        conn.pragma_update(None, "foreign_keys", true)
            .map_err(unavailable)?;
    }
    result
}

/// The first 16 bytes of every unencrypted SQLite file. An encrypted (SQLCipher) file starts with random bytes instead.
const PLAIN_HEADER: &[u8; 16] = b"SQLite format 3\0";

fn is_plain_sqlite(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 16];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok_and(|()| &head == PLAIN_HEADER)
}

/// SQLCipher's raw-key form: the 256-bit key is used as it is (no password stretching; it is already random).
fn key_pragma(key: &[u8; 32]) -> zeroize::Zeroizing<String> {
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    zeroize::Zeroizing::new(format!("x'{hex}'"))
}

fn sibling(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

/// Turn an unencrypted database file into an encrypted one, in place. The encrypted copy is written beside it and then
/// renamed over it (atomic), so an interruption leaves either the old file or the new one, never half of each. The
/// old journal files and pre-migration copies, which may hold readable pages, are removed.
fn encrypt_in_place(path: &Path, key: &[u8; 32]) -> Result<(), StorageError> {
    let tmp = sibling(path, ".encrypting");
    let drop_tmp = || {
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let _ = std::fs::remove_file(sibling(&tmp, suffix));
        }
    };
    drop_tmp();
    // A copy that cannot be finished (a full disk) must not stay behind: it would hold part of the messages, and the
    // next start would try (and fail) again with even less room.
    let made = write_encrypted_copy(path, &tmp, key);
    if made.is_err() {
        drop_tmp();
    }
    made?;
    std::fs::rename(&tmp, path).map_err(|e| {
        drop_tmp();
        unavailable(e)
    })?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(sibling(path, suffix));
    }
    Ok(())
}

fn write_encrypted_copy(path: &Path, tmp: &Path, key: &[u8; 32]) -> Result<(), StorageError> {
    {
        let conn = Connection::open(path).map_err(unavailable)?;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .map_err(unavailable)?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(unavailable)?;
        // Only start when the copy fits (the encrypted copy is about the size of the checkpointed file).
        if !has_room(path, file_len(path)) {
            return Err(StorageError::Unavailable);
        }
        let target = tmp.to_str().ok_or(StorageError::Unavailable)?;
        conn.execute(
            "ATTACH DATABASE ?1 AS encrypted KEY ?2",
            rusqlite::params![target, &*key_pragma(key)],
        )
        .map_err(unavailable)?;
        // Set before the export creates any table, so the encrypted database can give freed pages back.
        conn.execute_batch("PRAGMA encrypted.auto_vacuum = INCREMENTAL")
            .map_err(unavailable)?;
        conn.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))
            .map_err(unavailable)?;
        conn.execute_batch(&format!("PRAGMA encrypted.user_version = {version}"))
            .map_err(unavailable)?;
        conn.execute_batch("DETACH DATABASE encrypted")
            .map_err(unavailable)?;
    }
    Ok(())
}

/// The cap on the write-ahead log once checkpointed (bytes).
const WAL_LIMIT: i64 = 64 << 20;

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

/// Bytes free on the file system that holds `path` (`None` if it cannot be told).
fn available_space(path: &Path) -> Option<u64> {
    let dir = path.parent()?;
    fs4::available_space(if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    })
    .ok()
}

/// Is there room for `bytes` more, with a margin left for the database's own writes? An unknown answer counts as yes
/// (the write then fails cleanly if there is not).
fn has_room(path: &Path, bytes: u64) -> bool {
    available_space(path).is_none_or(|free| free > bytes.saturating_add(16 << 20))
}

/// Give space back after a large delete: free pages are returned to the file system (where the database was made with
/// incremental auto-vacuum) and the write-ahead log is emptied and cut back. Best effort: the delete itself has already
/// committed, and on a full disk this may fail and is simply tried again after the next delete.
fn reclaim(conn: &Connection) {
    // Each step frees one page, so the statement is run to its end (a single step would free one page only).
    if let Ok(mut stmt) = conn.prepare("PRAGMA incremental_vacuum") {
        if let Ok(mut rows) = stmt.query([]) {
            while let Ok(Some(_)) = rows.next() {}
        }
    }
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
}

/// Remove pre-migration copies: before the database is opened only the unencrypted ones (an interruption between
/// [`encrypt_in_place`]'s rename and its cleanup would otherwise leave readable copies forever), and every copy once
/// the database has opened, migrated and passed its integrity check. A copy is only for getting back a database that a
/// failed migration broke; kept after that, it would hold messages that were erased or deleted for everyone later.
fn remove_backups(path: &Path, only_plain: bool) {
    if let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) {
        let prefix = format!("{name}.bak-v");
        if let Ok(entries) = std::fs::read_dir(if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        }) {
            for e in entries.flatten() {
                if e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with(&prefix))
                    && (!only_plain || is_plain_sqlite(&e.path()))
                {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
}

impl SqliteStorage {
    /// Up to `len` bytes of the `bytes` of the row of `table` (`files` or `file_parts`) for `id`, from `offset`, read
    /// without loading the rest.
    fn read_blob(
        &self,
        table: &str,
        id: &MessageId,
        offset: u64,
        len: usize,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        let conn = self.lock();
        let rowid: Option<i64> = conn
            .query_row(
                &format!("SELECT rowid FROM {table} WHERE message_id = ?1"),
                params![id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(unavailable)?;
        let Some(rowid) = rowid else {
            return Ok(None);
        };
        let blob = conn
            .blob_open("main", table, "bytes", rowid, true)
            .map_err(unavailable)?;
        let total = blob.len();
        let from = usize::try_from(offset).map_or(total, |o| o.min(total));
        let mut out = vec![0u8; len.min(total - from)];
        blob.read_at_exact(&mut out, from).map_err(unavailable)?;
        Ok(Some(out))
    }

    /// Open (and migrate) an unencrypted database file. Only for tests and one-off tools: the apps use
    /// [`Self::open_encrypted`].
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        Self::open_with(path, MIGRATIONS)
    }

    /// Open (and migrate) the database encrypted with `key` (SQLCipher: AES-256 over every page, including indexes,
    /// the journal and free pages). An unencrypted database from an older version is encrypted in place first.
    /// A file this key does not open gives [`StorageError::Corrupt`].
    pub fn open_encrypted(path: &Path, key: &[u8; 32]) -> Result<Self, StorageError> {
        if is_plain_sqlite(path) {
            encrypt_in_place(path, key)?;
        }
        remove_backups(path, true);
        let conn = Connection::open(path).map_err(unavailable)?;
        conn.pragma_update(None, "key", &*key_pragma(key))
            .map_err(unavailable)?;
        // The first read is where a wrong key shows ("file is not a database"). Any other failure (a full disk, a busy
        // file, no memory) is passing: it must not read as a wrong key, which makes the app set the database aside.
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(|e| match e {
            rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::NotADatabase => {
                StorageError::Corrupt
            }
            _ => StorageError::Unavailable,
        })?;
        init(&conn, MIGRATIONS, Some(path))?;
        // Opened, migrated and checked: the pre-migration copies are no longer needed.
        remove_backups(path, false);
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Is there an encrypted database at `path` (one that needs its key)?
    pub fn is_encrypted_file(path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|m| m.len() > 0) && !is_plain_sqlite(path)
    }

    #[doc(hidden)]
    pub fn open_with(path: &Path, migrations: &[&str]) -> Result<Self, StorageError> {
        let conn = Connection::open(path).map_err(unavailable)?;
        init(&conn, migrations, Some(path))?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// A throwaway in-memory database.
    pub fn in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory().map_err(unavailable)?;
        init(&conn, MIGRATIONS, None)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn schema_version(&self) -> Result<i64, StorageError> {
        self.lock()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(unavailable)
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn conversation_key(c: &ConversationId) -> String {
    match c {
        ConversationId::Direct(u) => format!("direct:{u}"),
        ConversationId::Group(g) => format!("group:{g}"),
        ConversationId::Channel(n) => format!("chan:{n}"),
    }
}

fn parse_conversation(s: &str) -> Option<ConversationId> {
    let (kind, rest) = s.split_once(':')?;
    match kind {
        "direct" => UserId::new(rest).ok().map(ConversationId::Direct),
        "group" => GroupId::new(rest).ok().map(ConversationId::Group),
        "chan" => Some(ConversationId::Channel(rest.to_owned())),
        _ => None,
    }
}

fn state_str(s: DeliveryState) -> &'static str {
    match s {
        DeliveryState::Queued => "QUEUED",
        DeliveryState::Sent => "SENT",
        DeliveryState::Delivered => "DELIVERED",
        DeliveryState::Read => "READ",
        DeliveryState::Failed => "FAILED",
        DeliveryState::Expired => "EXPIRED",
        DeliveryState::Cancelled => "CANCELLED",
    }
}

fn parse_state(s: &str) -> Option<DeliveryState> {
    Some(match s {
        "QUEUED" => DeliveryState::Queued,
        "SENT" => DeliveryState::Sent,
        "DELIVERED" => DeliveryState::Delivered,
        "READ" => DeliveryState::Read,
        "FAILED" => DeliveryState::Failed,
        "EXPIRED" => DeliveryState::Expired,
        "CANCELLED" => DeliveryState::Cancelled,
        _ => return None,
    })
}

/// Check the replacement size against the database's shared attachment budget.
fn check_attachment_room(
    tx: &rusqlite::Transaction<'_>,
    replacing_file: Option<&str>,
    replacing_part: Option<&str>,
    size: u64,
) -> Result<(), StorageError> {
    let used: i64 = tx
        .query_row(
            "SELECT
                (SELECT COALESCE(SUM(COALESCE(size, length(bytes))), 0) FROM files
                 WHERE ?1 IS NULL OR message_id != ?1) +
                (SELECT COALESCE(SUM(size), 0) FROM file_stage
                 WHERE ?2 IS NULL OR message_id != ?2)",
            params![replacing_file, replacing_part],
            |row| row.get(0),
        )
        .map_err(unavailable)?;
    let used = u64::try_from(used).map_err(|_| StorageError::Corrupt)?;
    if used.saturating_add(size) > MAX_STORED_FILE_BYTES {
        return Err(StorageError::Full);
    }
    Ok(())
}

fn apply_op(tx: &rusqlite::Transaction<'_>, op: &StorageOp) -> Result<(), StorageError> {
    let rej = |_| StorageError::Rejected;
    match op {
        StorageOp::PutContact(c) => {
            tx.prepare_cached(
                "INSERT INTO contacts (uid, card, name, trust, checked, introduced_by, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(uid) DO UPDATE SET card=?2, name=?3, trust=?4, checked=?5, introduced_by=?6",
            )
            .and_then(|mut s| {
                s.execute(params![
                    c.uid.as_str(),
                    c.card,
                    c.name,
                    if c.trust == ContactTrust::Verified { "verified" } else { "introduced" },
                    i64::from(c.checked),
                    c.introduced_by.as_ref().map(UserId::as_str),
                    c.created_at
                ])
            })
            .map_err(rej)?;
        }
        StorageOp::DeleteContact(u) => {
            tx.execute("DELETE FROM contacts WHERE uid = ?1", params![u.as_str()])
                .map_err(rej)?;
        }
        StorageOp::InsertMessage(m) => {
            let msg = &m.message;
            tx.prepare_cached(
                "INSERT OR IGNORE INTO messages (message_id, conversation, client_message_id, sender_id, text, client_created_at,
                 kind, transport, delivery_state, read_at, reply_id, reply_author, reply_preview)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            )
            .and_then(|mut s| {
                s.execute(params![
                    msg.message_id.as_str(),
                    conversation_key(&m.conversation),
                    msg.client_message_id.as_str(),
                    msg.sender_id.as_str(),
                    msg.text,
                    msg.client_created_at,
                    if msg.kind == MessageKind::Text { "text" } else { "file" },
                    if msg.transport == TransportKind::P2p { "p2p" } else { "relay" },
                    state_str(msg.delivery_state),
                    msg.read_at,
                    msg.reply_to.as_ref().map(|r| r.id.clone()),
                    msg.reply_to.as_ref().map(|r| r.author.clone()),
                    msg.reply_to.as_ref().map(|r| r.preview.clone()),
                ])
            })
            .map_err(rej)?;
        }
        StorageOp::SetDelivery { id, state, read_at } => {
            let n = tx
                .execute(
                    "UPDATE messages SET delivery_state = ?2, read_at = COALESCE(?3, read_at) WHERE message_id = ?1",
                    params![id.as_str(), state_str(*state), read_at],
                )
                .map_err(rej)?;
            if n == 0 {
                return Err(StorageError::Rejected);
            }
        }
        StorageOp::Erase(scope) => {
            let sql: &[&str] = match scope {
                EraseScope::Conversation(c) => {
                    for q in [
                        "DELETE FROM file_chunks WHERE message_id IN (SELECT message_id FROM messages WHERE conversation = ?1)",
                        "DELETE FROM file_stage WHERE message_id IN (SELECT message_id FROM messages WHERE conversation = ?1)",
                    ] {
                        tx.execute(q, params![conversation_key(c)]).map_err(rej)?;
                    }
                    tx.execute(
                        "DELETE FROM messages WHERE conversation = ?1",
                        params![conversation_key(c)],
                    )
                    .map_err(rej)?;
                    &[]
                }
                EraseScope::Messages => &[
                    "DELETE FROM messages",
                    "DELETE FROM file_chunks",
                    "DELETE FROM file_stage",
                ],
                EraseScope::Contacts => &["DELETE FROM contacts"],
                EraseScope::Files => &[
                    "DELETE FROM files",
                    "DELETE FROM file_chunks",
                    "DELETE FROM file_stage",
                ],
                EraseScope::Outbox => &["DELETE FROM outbox"],
                EraseScope::All => &[
                    "DELETE FROM messages",
                    "DELETE FROM contacts",
                    "DELETE FROM kv",
                    "DELETE FROM outbox",
                    "DELETE FROM files",
                    "DELETE FROM file_chunks",
                    "DELETE FROM file_stage",
                ],
            };
            for q in sql {
                tx.execute(q, []).map_err(rej)?;
            }
        }
        StorageOp::SetReaction {
            message_id,
            uid,
            emoji,
        } => {
            // The message must exist (the foreign key enforces it for inserts).
            match emoji {
                Some(e) => tx
                    .execute(
                        "INSERT INTO reactions (message_id, uid, emoji) VALUES (?1,?2,?3)
                         ON CONFLICT(message_id, uid) DO UPDATE SET emoji = ?3",
                        params![message_id.as_str(), uid.as_str(), e],
                    )
                    .map(|_| ())
                    .map_err(rej)?,
                None => {
                    tx.execute(
                        "DELETE FROM reactions WHERE message_id = ?1 AND uid = ?2",
                        params![message_id.as_str(), uid.as_str()],
                    )
                    .map_err(rej)?;
                }
            }
        }
        StorageOp::MoveConversation { from, to } => {
            tx.execute(
                "UPDATE messages SET conversation = ?2 WHERE conversation = ?1",
                params![conversation_key(from), conversation_key(to)],
            )
            .map_err(rej)?;
        }
        StorageOp::RenameUser { from, to } => {
            let (old, new) = (from.as_str(), to.as_str());
            let (old_chat, new_chat) = (
                conversation_key(&ConversationId::Direct(from.clone())),
                conversation_key(&ConversationId::Direct(to.clone())),
            );
            // Where the new id already has a row, the old one goes (OR IGNORE leaves it, the DELETE removes it).
            for (sql, a, b) in [
                (
                    "UPDATE OR IGNORE contacts SET uid = ?2 WHERE uid = ?1",
                    old,
                    new,
                ),
                ("DELETE FROM contacts WHERE uid = ?1", old, new),
                (
                    "UPDATE contacts SET introduced_by = ?2 WHERE introduced_by = ?1",
                    old,
                    new,
                ),
                (
                    "UPDATE messages SET conversation = ?2 WHERE conversation = ?1",
                    &old_chat,
                    &new_chat,
                ),
                (
                    "UPDATE messages SET sender_id = ?2 WHERE sender_id = ?1",
                    old,
                    new,
                ),
                (
                    "UPDATE messages SET reply_author = ?2 WHERE reply_author = ?1",
                    old,
                    new,
                ),
                (
                    "UPDATE OR IGNORE outbox SET recipient = ?2 WHERE recipient = ?1",
                    old,
                    new,
                ),
                ("DELETE FROM outbox WHERE recipient = ?1", old, new),
                (
                    "UPDATE OR IGNORE reactions SET uid = ?2 WHERE uid = ?1",
                    old,
                    new,
                ),
                ("DELETE FROM reactions WHERE uid = ?1", old, new),
            ] {
                if sql.starts_with("DELETE") {
                    tx.execute(sql, params![a]).map_err(rej)?;
                } else {
                    tx.execute(sql, params![a, b]).map_err(rej)?;
                }
            }
        }
        StorageOp::Tombstone(id) => {
            let changed = tx
                .execute(
                    "UPDATE messages SET text = '', kind = 'text', reply_id = NULL, reply_author = NULL, reply_preview = NULL,
                     deleted = 1 WHERE message_id = ?1",
                    params![id.as_str()],
                )
                .map_err(rej)?;
            if changed == 0 {
                return Err(StorageError::Rejected);
            }
            for q in [
                "DELETE FROM file_chunks WHERE message_id = ?1 AND message_id NOT IN (SELECT message_id FROM file_stage)",
                "DELETE FROM files WHERE message_id = ?1",
                "DELETE FROM reactions WHERE message_id = ?1",
                "DELETE FROM outbox WHERE message_id = ?1",
            ] {
                tx.execute(q, params![id.as_str()]).map_err(rej)?;
            }
        }
        StorageOp::PutFile(f) => {
            check_attachment_room(tx, Some(f.message_id.as_str()), None, f.bytes.len() as u64)?;
            tx.execute(
                "DELETE FROM file_chunks WHERE message_id = ?1 AND message_id NOT IN (SELECT message_id FROM file_stage)",
                params![f.message_id.as_str()],
            )
            .map_err(rej)?;
            tx.prepare_cached(
                "INSERT INTO files (message_id, name, mime, bytes, size) VALUES (?1,?2,?3,?4,NULL)
                 ON CONFLICT(message_id) DO UPDATE SET name=?2, mime=?3, bytes=?4, size=NULL",
            )
            .and_then(|mut s| s.execute(params![f.message_id.as_str(), f.name, f.mime, f.bytes]))
            .map_err(rej)?;
        }
        StorageOp::CommitPart {
            message_id,
            name,
            mime,
        } => {
            let size: i64 = tx
                .query_row(
                    "SELECT size FROM file_stage WHERE message_id = ?1",
                    params![message_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(rej)?;
            let known: i64 = tx
                .query_row(
                    "SELECT count(*) FROM messages WHERE message_id = ?1 AND deleted = 0",
                    params![message_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(rej)?;
            if known == 0 {
                return Err(StorageError::Rejected);
            }
            let size_u = u64::try_from(size).map_err(|_| StorageError::Corrupt)?;
            if size_u == 0 {
                return Err(StorageError::Rejected);
            }
            let expected =
                i64::try_from(size_u.div_ceil(CHUNK)).map_err(|_| StorageError::Rejected)?;
            let (count, valid): (i64, i64) = tx.query_row(
                "SELECT count(*), coalesce(sum(CASE WHEN idx >= 0 AND idx < ?2 AND length(bytes) = min(?3, ?4 - idx * ?3) THEN 1 ELSE 0 END), 0) FROM file_chunks WHERE message_id = ?1",
                params![message_id.as_str(), expected, CHUNK as i64, size],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ).map_err(rej)?;
            if count != expected || valid != expected {
                return Err(StorageError::Rejected);
            }
            // The staged rows become the file's own: nothing is copied.
            tx.execute(
                "INSERT INTO files (message_id, name, mime, bytes, size) VALUES (?1,?2,?3,zeroblob(0),?4)
                 ON CONFLICT(message_id) DO UPDATE SET name=?2, mime=?3, bytes=zeroblob(0), size=?4",
                params![message_id.as_str(), name, mime, size],
            )
            .map_err(rej)?;
            tx.execute(
                "DELETE FROM file_stage WHERE message_id = ?1",
                params![message_id.as_str()],
            )
            .map_err(rej)?;
        }
        StorageOp::DeleteMessage(id) => {
            // A file still being received goes too: its listing is dropped here, so its pieces would otherwise stay readable on
            // disk until the next sweep.
            for q in [
                "DELETE FROM file_stage WHERE message_id = ?1",
                "DELETE FROM file_chunks WHERE message_id = ?1",
            ] {
                tx.execute(q, params![id.as_str()]).map_err(rej)?;
            }
            tx.execute(
                "DELETE FROM messages WHERE message_id = ?1",
                params![id.as_str()],
            )
            .map_err(rej)?;
        }
        StorageOp::PutOutbox(e) => {
            // The foreign key makes an entry for an unknown message fail, rolling back the whole batch.
            tx.prepare_cached(
                "INSERT INTO outbox (message_id, recipient, attempts, next_try_ms, expires_at_ms, can_cancel_group_send) VALUES (?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(message_id, recipient) DO UPDATE SET attempts=?3, next_try_ms=?4, expires_at_ms=?5, can_cancel_group_send=?6",
            )
            .and_then(|mut s| s.execute(params![e.message_id.as_str(), e.recipient.as_str(), e.attempts, e.next_try_ms, e.expires_at_ms, e.can_cancel_group_send]))
            .map_err(rej)?;
        }
        StorageOp::RemoveOutbox {
            message_id,
            recipient,
        } => {
            tx.execute(
                "DELETE FROM outbox WHERE message_id = ?1 AND recipient = ?2",
                params![message_id.as_str(), recipient.as_str()],
            )
            .map_err(rej)?;
        }
        StorageOp::SetKv { key, value } => {
            tx.execute("INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2", params![key, value]).map_err(rej)?;
        }
    }
    Ok(())
}

const MESSAGE_SELECT: &str =
    "SELECT message_id, conversation, client_message_id, sender_id, text, client_created_at,
    kind, transport, delivery_state, read_at, reply_id, reply_author, reply_preview FROM messages";

fn read_messages(
    stmt: &mut rusqlite::Statement<'_>,
    args: impl rusqlite::Params,
) -> Result<Vec<StoredMessage>, StorageError> {
    let rows = stmt
        .query_map(args, |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, Option<i64>>(9)?,
                (
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, Option<String>>(11)?,
                    r.get::<_, Option<String>>(12)?,
                ),
            ))
        })
        .map_err(unavailable)?;
    let mut out = Vec::new();
    for row in rows {
        let (
            id,
            conv,
            cid,
            sender,
            text,
            at,
            kind,
            transport,
            state,
            read_at,
            (rid, rauthor, rprev),
        ) = row.map_err(|_| StorageError::Corrupt)?;
        let bad = |_| StorageError::Corrupt;
        out.push(StoredMessage {
            conversation: parse_conversation(&conv).ok_or(StorageError::Corrupt)?,
            message: ChatMessage {
                message_id: MessageId::new(id).map_err(bad)?,
                client_message_id: MessageId::new(cid).map_err(bad)?,
                sender_id: UserId::new(sender).map_err(bad)?,
                text,
                client_created_at: at,
                kind: if kind == "file" {
                    MessageKind::File
                } else {
                    MessageKind::Text
                },
                transport: if transport == "relay" {
                    TransportKind::Relay
                } else {
                    TransportKind::P2p
                },
                delivery_state: parse_state(&state).ok_or(StorageError::Corrupt)?,
                reply_to: match (rid, rauthor, rprev) {
                    (Some(id), Some(author), Some(preview)) => Some(ReplyRef {
                        id,
                        author,
                        preview,
                    }),
                    _ => None,
                },
                read_at,
            },
        });
    }
    Ok(out)
}

/// Up to `len` bytes from `offset` of a file kept as rows of `file_chunks` (`size` bytes in all). A piece that was never
/// written reads as zeros, as the bytes of a new file do.
fn read_chunks(
    conn: &Connection,
    id: &MessageId,
    size: u64,
    offset: u64,
    len: usize,
    allow_sparse: bool,
) -> Result<Vec<u8>, StorageError> {
    let end = offset.saturating_add(len as u64).min(size);
    let mut out = Vec::with_capacity(usize::try_from(end.saturating_sub(offset)).unwrap_or(0));
    let mut at = offset;
    while at < end {
        let (idx, within) = (at / CHUNK, at % CHUNK);
        let n = (CHUNK - within).min(end - at);
        let rowid: Option<i64> = conn
            .query_row(
                "SELECT rowid FROM file_chunks WHERE message_id = ?1 AND idx = ?2",
                params![
                    id.as_str(),
                    i64::try_from(idx).map_err(|_| StorageError::Rejected)?
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(unavailable)?;
        let n = usize::try_from(n).map_err(|_| StorageError::Rejected)?;
        match rowid {
            Some(rowid) => {
                let blob = conn
                    .blob_open("main", "file_chunks", "bytes", rowid, true)
                    .map_err(unavailable)?;
                let from = usize::try_from(within).map_err(|_| StorageError::Rejected)?;
                let have = blob.len().saturating_sub(from).min(n);
                if have != n && !allow_sparse {
                    return Err(StorageError::Corrupt);
                }
                let mut piece = vec![0u8; have];
                blob.read_at_exact(&mut piece, from).map_err(unavailable)?;
                out.extend_from_slice(&piece);
                out.resize(out.len() + (n - have), 0);
            }
            None if allow_sparse => out.resize(out.len() + n, 0),
            None => return Err(StorageError::Corrupt),
        }
        at += n as u64;
    }
    Ok(out)
}

/// `data` written at `offset` into the rows of `file_chunks` for a file of `size` bytes, creating the rows it touches.
fn write_chunks(
    conn: &Connection,
    id: &MessageId,
    size: u64,
    offset: u64,
    data: &[u8],
) -> Result<(), StorageError> {
    let mut at = offset;
    let mut rest = data;
    while !rest.is_empty() {
        let (idx, within) = (at / CHUNK, at % CHUNK);
        let row_len = CHUNK.min(size - idx * CHUNK);
        let n = usize::try_from((CHUNK - within).min(rest.len() as u64))
            .map_err(|_| StorageError::Rejected)?;
        let idx = i64::try_from(idx).map_err(|_| StorageError::Rejected)?;
        let have: Option<(i64, i64)> = conn
            .query_row(
                "SELECT rowid, length(bytes) FROM file_chunks WHERE message_id = ?1 AND idx = ?2",
                params![id.as_str(), idx],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(unavailable)?;
        let want = i64::try_from(row_len).map_err(|_| StorageError::Rejected)?;
        let rowid = match have {
            Some((rowid, len)) if len == want => rowid,
            _ => {
                conn.execute(
                    "INSERT INTO file_chunks (message_id, idx, bytes) VALUES (?1, ?2, zeroblob(?3))
                     ON CONFLICT(message_id, idx) DO UPDATE SET bytes = zeroblob(?3)",
                    params![id.as_str(), idx, want],
                )
                .map_err(unavailable)?;
                conn.query_row(
                    "SELECT rowid FROM file_chunks WHERE message_id = ?1 AND idx = ?2",
                    params![id.as_str(), idx],
                    |r| r.get(0),
                )
                .map_err(unavailable)?
            }
        };
        let mut blob = conn
            .blob_open("main", "file_chunks", "bytes", rowid, false)
            .map_err(unavailable)?;
        let (piece, tail) = rest.split_at(n);
        blob.write_at(
            piece,
            usize::try_from(within).map_err(|_| StorageError::Rejected)?,
        )
        .map_err(unavailable)?;
        rest = tail;
        at += n as u64;
    }
    Ok(())
}

impl Storage for SqliteStorage {
    fn apply(&self, batch: &[StorageOp]) -> Result<(), StorageError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(unavailable)?;
        for op in batch {
            // On any error the transaction is dropped without commit, which rolls back every earlier op in the batch.
            apply_op(&tx, op)?;
        }
        tx.commit().map_err(unavailable)?;
        if batch.iter().any(|op| {
            matches!(
                op,
                StorageOp::Erase(_) | StorageOp::DeleteMessage(_) | StorageOp::Tombstone(_)
            )
        }) {
            reclaim(&conn);
        }
        Ok(())
    }

    fn contacts(&self) -> Result<Vec<StoredContact>, StorageError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT uid, card, name, trust, checked, introduced_by, created_at FROM contacts ORDER BY uid")
            .map_err(unavailable)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            })
            .map_err(unavailable)?;
        let mut out = Vec::new();
        for row in rows {
            let (uid, card, name, trust, checked, introduced_by, created_at) =
                row.map_err(|_| StorageError::Corrupt)?;
            out.push(StoredContact {
                uid: UserId::new(uid).map_err(|_| StorageError::Corrupt)?,
                card,
                name,
                trust: if trust == "verified" {
                    ContactTrust::Verified
                } else {
                    ContactTrust::Introduced
                },
                checked: checked != 0,
                introduced_by: introduced_by
                    .map(UserId::new)
                    .transpose()
                    .map_err(|_| StorageError::Corrupt)?,
                created_at,
            });
        }
        Ok(out)
    }

    fn messages(&self) -> Result<Vec<StoredMessage>, StorageError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "{MESSAGE_SELECT} ORDER BY client_created_at, message_id"
            ))
            .map_err(unavailable)?;
        read_messages(&mut stmt, [])
    }

    fn message_metadata(&self) -> Result<Vec<StoredMessageMeta>, StorageError> {
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT message_id, conversation, sender_id, client_created_at, kind, delivery_state, read_at FROM messages"
        ).map_err(unavailable)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                ))
            })
            .map_err(unavailable)?;
        rows.map(|row| {
            let (id, conv, sender, at, kind, state, read_at) =
                row.map_err(|_| StorageError::Corrupt)?;
            Ok(StoredMessageMeta {
                id: MessageId::new(id).map_err(|_| StorageError::Corrupt)?,
                conversation: parse_conversation(&conv).ok_or(StorageError::Corrupt)?,
                sender: UserId::new(sender).map_err(|_| StorageError::Corrupt)?,
                at,
                kind: if kind == "file" {
                    MessageKind::File
                } else {
                    MessageKind::Text
                },
                delivery: parse_state(&state).ok_or(StorageError::Corrupt)?,
                read_at,
            })
        })
        .collect()
    }

    fn messages_by_id(
        &self,
        ids: &std::collections::BTreeSet<MessageId>,
    ) -> Result<Vec<StoredMessage>, StorageError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!("{MESSAGE_SELECT} WHERE message_id = ?1"))
            .map_err(unavailable)?;
        let mut messages = Vec::with_capacity(ids.len());
        for id in ids {
            messages.extend(read_messages(&mut stmt, [id.as_str()])?);
        }
        Ok(messages)
    }

    fn outbox(&self) -> Result<Vec<OutboxEntry>, StorageError> {
        let conn = self.lock();
        let mut stmt = conn.prepare_cached("SELECT message_id, recipient, attempts, next_try_ms, expires_at_ms, can_cancel_group_send FROM outbox ORDER BY next_try_ms, message_id").map_err(unavailable)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            })
            .map_err(unavailable)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, recipient, attempts, next, expires_at_ms, can_cancel_group_send) =
                row.map_err(|_| StorageError::Corrupt)?;
            out.push(OutboxEntry {
                message_id: MessageId::new(id).map_err(|_| StorageError::Corrupt)?,
                recipient: UserId::new(recipient).map_err(|_| StorageError::Corrupt)?,
                attempts,
                next_try_ms: next,
                expires_at_ms,
                can_cancel_group_send,
            });
        }
        Ok(out)
    }

    fn file_info(&self, id: &MessageId) -> Result<Option<privcord_ports::FileInfo>, StorageError> {
        self.lock()
            .query_row(
                "SELECT mime, COALESCE(size, length(bytes)), name FROM files WHERE message_id = ?1",
                params![id.as_str()],
                |r| {
                    let size: i64 = r.get(1)?;
                    Ok(privcord_ports::FileInfo {
                        mime: r.get(0)?,
                        name: r.get(2)?,
                        size: u64::try_from(size).unwrap_or(0),
                    })
                },
            )
            .optional()
            .map_err(unavailable)
    }

    fn file(&self, id: &MessageId) -> Result<Option<StoredFile>, StorageError> {
        let conn = self.lock();
        let row: Option<(String, String, Vec<u8>, Option<i64>)> = conn
            .query_row(
                "SELECT name, mime, bytes, size FROM files WHERE message_id = ?1",
                params![id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(unavailable)?;
        let Some((name, mime, bytes, size)) = row else {
            return Ok(None);
        };
        let bytes = match size {
            None => bytes,
            Some(size) => {
                let size = u64::try_from(size).unwrap_or(0);
                // Too big to hand back whole: it is read in pieces (`file_read`) or written out (`save_file_to`).
                if size > MAX_WHOLE_READ {
                    return Ok(None);
                }
                read_chunks(
                    &conn,
                    id,
                    size,
                    0,
                    usize::try_from(size).unwrap_or(0),
                    false,
                )?
            }
        };
        Ok(Some(StoredFile {
            message_id: id.clone(),
            name,
            mime,
            bytes,
        }))
    }

    fn file_read(
        &self,
        id: &MessageId,
        offset: u64,
        len: usize,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        let conn = self.lock();
        let size: Option<Option<i64>> = conn
            .query_row(
                "SELECT size FROM files WHERE message_id = ?1",
                params![id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(unavailable)?;
        match size {
            None => Ok(None),
            Some(None) => {
                drop(conn);
                self.read_blob("files", id, offset, len)
            }
            Some(Some(size)) => read_chunks(
                &conn,
                id,
                u64::try_from(size).map_err(|_| StorageError::Corrupt)?,
                offset,
                len,
                false,
            )
            .map(Some),
        }
    }

    fn free_bytes(&self) -> Option<u64> {
        let conn = self.conn.lock().ok()?;
        available_space(Path::new(conn.path()?))
    }

    fn part_write(
        &self,
        id: &MessageId,
        size: u64,
        offset: u64,
        data: &[u8],
    ) -> Result<(), StorageError> {
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(StorageError::Rejected)?;
        if end > size {
            return Err(StorageError::Rejected);
        }
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(unavailable)?;
        // A file already stored under this id owns its chunks: a late piece must not reset them.
        let committed: Option<Option<i64>> = tx
            .query_row(
                "SELECT size FROM files WHERE message_id = ?1",
                params![id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(unavailable)?;
        if matches!(committed, Some(Some(_))) {
            return Err(StorageError::Rejected);
        }
        let have: Option<i64> = tx
            .query_row(
                "SELECT size FROM file_stage WHERE message_id = ?1",
                params![id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(unavailable)?;
        let size_i = i64::try_from(size).map_err(|_| StorageError::Rejected)?;
        // One transaction: a crash between clearing the old pieces and listing the new size would leave the old size listed
        // over missing pieces, which read back as zeros.
        if have != Some(size_i) {
            check_attachment_room(&tx, None, Some(id.as_str()), size)?;
            // Another file under this id (or none yet): start from nothing.
            tx.execute(
                "DELETE FROM file_chunks WHERE message_id = ?1",
                params![id.as_str()],
            )
            .map_err(unavailable)?;
            tx.execute(
                "INSERT INTO file_stage (message_id, size) VALUES (?1, ?2)
                 ON CONFLICT(message_id) DO UPDATE SET size = ?2",
                params![id.as_str(), size_i],
            )
            .map_err(unavailable)?;
        }
        write_chunks(&tx, id, size, offset, data)?;
        tx.commit().map_err(unavailable)
    }

    fn part_read(
        &self,
        id: &MessageId,
        offset: u64,
        len: usize,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        let conn = self.lock();
        let size: Option<i64> = conn
            .query_row(
                "SELECT size FROM file_stage WHERE message_id = ?1",
                params![id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(unavailable)?;
        match size {
            None => Ok(None),
            Some(size) => read_chunks(
                &conn,
                id,
                u64::try_from(size).map_err(|_| StorageError::Corrupt)?,
                offset,
                len,
                true,
            )
            .map(Some),
        }
    }

    fn part_drop(&self, id: &MessageId) -> Result<(), StorageError> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(unavailable)?;
        tx.execute(
            "DELETE FROM file_stage WHERE message_id = ?1",
            params![id.as_str()],
        )
        .map_err(unavailable)?;
        // The rows stay if the id is also a stored file's (a part is dropped after it was committed).
        tx.execute(
            "DELETE FROM file_chunks WHERE message_id = ?1
             AND message_id NOT IN (SELECT message_id FROM files WHERE size IS NOT NULL)",
            params![id.as_str()],
        )
        .map_err(unavailable)?;
        tx.commit().map_err(unavailable)?;
        reclaim(&conn);
        Ok(())
    }

    fn part_sweep(&self, keep: &[MessageId]) -> Result<(), StorageError> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(unavailable)?;
        let mut stmt = tx
            .prepare_cached("SELECT message_id FROM file_stage")
            .map_err(unavailable)?;
        let ids: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .map_err(unavailable)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(unavailable)?;
        drop(stmt);
        for id in ids {
            if !keep.iter().any(|k| k.as_str() == id) {
                tx.execute("DELETE FROM file_stage WHERE message_id = ?1", params![id])
                    .map_err(unavailable)?;
            }
        }
        // Rows that belong to neither a file being received nor a stored file (left by a crash, or by a message that was
        // deleted) go too.
        tx.execute(
            "DELETE FROM file_chunks WHERE message_id NOT IN (SELECT message_id FROM file_stage)
             AND message_id NOT IN (SELECT message_id FROM files WHERE size IS NOT NULL)",
            [],
        )
        .map_err(unavailable)?;
        tx.commit().map_err(unavailable)?;
        reclaim(&conn);
        Ok(())
    }

    fn reactions(&self) -> Result<Vec<StoredReaction>, StorageError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT message_id, uid, emoji FROM reactions ORDER BY message_id, uid")
            .map_err(unavailable)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(unavailable)?;
        let mut out = Vec::new();
        for row in rows {
            let (m, u, emoji) = row.map_err(unavailable)?;
            out.push(StoredReaction {
                message_id: MessageId::new(m).map_err(|_| StorageError::Corrupt)?,
                uid: UserId::new(u).map_err(|_| StorageError::Corrupt)?,
                emoji,
            });
        }
        Ok(out)
    }

    fn deleted(&self) -> Result<Vec<MessageId>, StorageError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT message_id FROM messages WHERE deleted = 1")
            .map_err(unavailable)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(unavailable)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(MessageId::new(row.map_err(unavailable)?).map_err(|_| StorageError::Corrupt)?);
        }
        Ok(out)
    }

    fn kv(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.lock()
            .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()
            .map_err(unavailable)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn production_v5_encrypted_database_upgrades_with_history_and_pending_transfers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("production-v5.db");
        let key = [41; 32];
        let received = MessageId::new("received").unwrap();
        let pending = MessageId::new("pending").unwrap();
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "key", &*key_pragma(&key)).unwrap();
            init(&conn, MIGRATIONS.get(..5).unwrap(), Some(&path)).unwrap();
            conn.execute_batch(
                "INSERT INTO messages VALUES (
                    'received', 'direct:bob', 'received', 'bob', 'hello', 100,
                    'file', 'p2p', 'READ', 200, NULL, NULL, NULL, 0
                );
                INSERT INTO files (message_id, name, mime, bytes, size)
                    VALUES ('received', 'a.txt', 'text/plain', X'', 1);
                INSERT INTO reactions VALUES ('received', 'bob', '👍');
                INSERT INTO outbox VALUES ('received', 'bob', 2, 300);
                INSERT INTO file_stage VALUES ('pending', 1);
                INSERT INTO file_chunks VALUES ('received', 0, X'61'), ('pending', 0, X'62');
                INSERT INTO kv VALUES ('device_id', X'6162');",
            )
            .unwrap();
        }

        let db = SqliteStorage::open_encrypted(&path, &key).unwrap();
        assert!(SqliteStorage::is_encrypted_file(&path));
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        let messages = db.messages().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages.first().unwrap().message.text, "hello");
        assert_eq!(db.kv("device_id").unwrap().unwrap(), b"ab");
        assert_eq!(db.file(&received).unwrap().unwrap().bytes, b"a");
        assert_eq!(db.part_read(&pending, 0, 1).unwrap().unwrap(), b"b");
        assert_eq!(db.reactions().unwrap().len(), 1);
        let entries = db.outbox().unwrap();
        assert_eq!(entries.len(), 1);
        let entry = entries.first().unwrap();
        assert_eq!(entry.attempts, 2);
        assert_eq!(entry.expires_at_ms, None);
        assert!(!entry.can_cancel_group_send);
    }

    #[test]
    fn v7_delivery_upgrade_preserves_children_and_enforces_foreign_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v7.db");
        let id = MessageId::new("old-file").unwrap();
        {
            let db = SqliteStorage::open_with(&path, MIGRATIONS.get(..7).unwrap()).unwrap();
            db.lock()
                .execute_batch(
                    "INSERT INTO messages VALUES (
                        'old-file', 'direct:bob', 'old-file', 'alice', 'a.txt', 100,
                        'file', 'p2p', 'SENT', NULL, NULL, NULL, NULL, 0
                    );
                    INSERT INTO files (message_id, name, mime, bytes)
                        VALUES ('old-file', 'a.txt', 'text/plain', X'61');
                    INSERT INTO reactions VALUES ('old-file', 'bob', '👍');
                    INSERT INTO outbox VALUES ('old-file', 'bob', 1, 200, 300, 0);",
                )
                .unwrap();
        }

        let db = SqliteStorage::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(db.outbox().unwrap().len(), 1);
        assert_eq!(db.reactions().unwrap().len(), 1);
        assert_eq!(db.file(&id).unwrap().unwrap().bytes, b"a");
        for state in [DeliveryState::Expired, DeliveryState::Cancelled] {
            db.apply(&[StorageOp::SetDelivery {
                id: id.clone(),
                state,
                read_at: None,
            }])
            .unwrap();
            assert_eq!(
                db.messages()
                    .unwrap()
                    .first()
                    .unwrap()
                    .message
                    .delivery_state,
                state
            );
        }
        db.apply(&[StorageOp::DeleteMessage(id.clone())]).unwrap();
        assert!(db.outbox().unwrap().is_empty());
        assert!(db.reactions().unwrap().is_empty());
        assert!(db.file(&id).unwrap().is_none());
    }
}
