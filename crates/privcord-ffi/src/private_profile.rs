//! Offline startup for an already provisioned profile.

use super::{
    DatabaseKeyRead, FfiError, Ports, PrivcordEngine, SecureAdapter, SecureStoreCallbacks,
    SystemClock,
};
use privcord_crypto::rng::{random_array, OsEntropy};
use privcord_domain::UserId;
use privcord_ports::{Notification, Notifier, Transport, TransportError};
use privcord_storage::SqliteStorage;
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::Path,
    sync::{Arc, LazyLock, Mutex},
};
use zeroize::Zeroizing;

/// Platform key storage for private profiles. Use separate identity and
/// database-key entries under the supplied namespace, outside public slots.
#[uniffi::export(with_foreign)]
pub trait PrivateProfileSecureStoreCallbacks: Send + Sync {
    fn load_identity(&self, namespace: String) -> Option<Vec<u8>>;
    fn save_identity(&self, namespace: String, secrets: Vec<u8>) -> bool;
    fn delete_identity(&self, namespace: String);
    fn load_database_key(&self, namespace: String) -> DatabaseKeyRead;
    fn save_database_key(&self, namespace: String, key: Vec<u8>) -> bool;
}

static OPEN_PROFILES: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);

/// Held by the engine's secure port until the engine thread has closed its database.
pub(super) struct ProfileSecrets {
    namespace: String,
    store: Arc<dyn PrivateProfileSecureStoreCallbacks>,
}

impl Drop for ProfileSecrets {
    fn drop(&mut self) {
        if let Ok(mut open) = OPEN_PROFILES.lock() {
            open.remove(&self.namespace);
        }
    }
}

impl SecureStoreCallbacks for ProfileSecrets {
    fn load_identity(&self) -> Option<Vec<u8>> {
        self.store.load_identity(self.namespace.clone())
    }

    fn save_identity(&self, secrets: Vec<u8>) -> bool {
        self.store.save_identity(self.namespace.clone(), secrets)
    }

    fn delete_identity(&self) {
        self.store.delete_identity(self.namespace.clone());
    }

    fn load_database_key(&self) -> DatabaseKeyRead {
        self.store.load_database_key(self.namespace.clone())
    }

    fn save_database_key(&self, key: Vec<u8>) -> bool {
        self.store.save_database_key(self.namespace.clone(), key)
    }
}

struct Offline;

impl Transport for Offline {
    fn send(&self, _peer: &UserId, _frame: &str) -> Result<(), TransportError> {
        Err(TransportError::NotConnected)
    }
}

impl Notifier for Offline {
    fn notify(&self, _notification: Notification) {}
}

pub(super) fn start_offline(
    root: &Path,
    namespace: String,
    store: Arc<dyn PrivateProfileSecureStoreCallbacks>,
) -> Result<Arc<PrivcordEngine>, FfiError> {
    if !namespace.strip_prefix("private-v1-").is_some_and(|id| {
        id.len() == 64
            && id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }) {
        return Err(FfiError::InvalidArgument);
    }
    if !OPEN_PROFILES
        .lock()
        .map_err(|_| FfiError::Busy)?
        .insert(namespace.clone())
    {
        return Err(FfiError::Busy);
    }
    let secure = Arc::new(ProfileSecrets { namespace, store });
    let dir = root.join("private-profiles");
    let create = fs::DirBuilder::new();
    #[cfg(unix)]
    let create = {
        use std::os::unix::fs::DirBuilderExt;
        let mut create = create;
        create.mode(0o700);
        create
    };
    match create.create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            if !fs::symlink_metadata(&dir).is_ok_and(|metadata| metadata.is_dir()) {
                return Err(FfiError::Storage);
            }
        }
        Err(_) => return Err(FfiError::Storage),
    }
    let path = dir.join(format!("{}.db", secure.namespace));
    let existing = match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() && SqliteStorage::is_encrypted_file(&path) => true,
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        _ => return Err(FfiError::Storage),
    };
    let key: Zeroizing<[u8; 32]> = match secure.load_database_key() {
        DatabaseKeyRead::Found { key } => {
            let key = Zeroizing::new(key);
            Zeroizing::new(
                key.as_slice()
                    .try_into()
                    .map_err(|_| FfiError::SecureStorage)?,
            )
        }
        DatabaseKeyRead::Missing if !existing => {
            let key =
                Zeroizing::new(random_array(&mut OsEntropy).map_err(|_| FfiError::SecureStorage)?);
            if !secure.save_database_key(key.to_vec()) {
                return Err(FfiError::SecureStorage);
            }
            key
        }
        _ => return Err(FfiError::SecureStorage),
    };
    let storage = SqliteStorage::open_encrypted(&path, &key).map_err(|_| FfiError::Storage)?;
    let context = secure.namespace.clone();
    let ports = Ports {
        storage: Arc::new(storage),
        secure: Arc::new(SecureAdapter(secure.clone())),
        transport: Arc::new(Offline),
        clock: Arc::new(SystemClock),
        notifier: Arc::new(Offline),
        entropy: Box::new(OsEntropy),
    };
    PrivcordEngine::start_with_ports(ports, &context, Arc::new(Mutex::new(None)), Some(secure))
}
