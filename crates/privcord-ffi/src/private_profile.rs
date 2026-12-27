//! Isolated startup and relay transport for an already provisioned profile.

use super::{
    DatabaseKeyRead, FfiError, Ports, PrivcordEngine, SecureAdapter, SecureStoreCallbacks,
    SignalKind, SystemClock,
};
use privcord_crypto::rng::{random_array, OsEntropy};
use privcord_domain::{signaling::PutKind, UserId};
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

/// The anchor pin and network are supplied by the operator. The host generates
/// a fresh challenge and fetches the signed capabilities without credentials.
#[derive(Debug, uniffi::Record)]
pub struct PrivateProfileProof {
    pub anchor_key: String,
    pub network: String,
    pub challenge: String,
    pub signed_capabilities: String,
}

impl PrivateProfileProof {
    pub(super) fn namespace(&self) -> Result<String, FfiError> {
        if self.signed_capabilities.len() > 4096 {
            return Err(FfiError::InvalidArgument);
        }
        privcord_crypto::server_identity::verify_private_profile(
            &self.anchor_key,
            &self.challenge,
            &self.network,
            &self.signed_capabilities,
        )
        .ok_or(FfiError::InvalidArgument)
    }
}

/// Queues work for a verified private relay selected by the host. The host must
/// authenticate and admit each connection before reporting it available, and
/// refuse callbacks outside the active namespace.
#[uniffi::export(with_foreign)]
pub trait PrivateRelayCallbacks: Send + Sync {
    fn available(&self, namespace: String) -> bool;
    fn subscribe(&self, namespace: String, mailbox: String) -> bool;
    fn unsubscribe(&self, namespace: String, mailbox: String);
    fn publish(
        &self,
        namespace: String,
        mailbox: String,
        blob: String,
        kind: SignalKind,
        ttl_sec: u32,
    ) -> bool;
}

static OPEN_PROFILES: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);

/// Held by the engine's secure port until the engine thread has closed its database.
pub(super) struct ProfileSecrets {
    pub(super) namespace: String,
    store: Arc<dyn PrivateProfileSecureStoreCallbacks>,
    pub(super) relay_enabled: bool,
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

struct ProfileTransport {
    namespace: String,
    relay: Option<Arc<dyn PrivateRelayCallbacks>>,
}

impl Transport for ProfileTransport {
    fn send(&self, _peer: &UserId, _frame: &str) -> Result<(), TransportError> {
        Err(TransportError::NotConnected)
    }

    fn signal_available(&self) -> bool {
        self.relay
            .as_ref()
            .is_some_and(|relay| relay.available(self.namespace.clone()))
    }

    fn signal_subscribe(&self, mailbox: &str) -> Result<(), TransportError> {
        let relay = self.relay.as_ref().ok_or(TransportError::NotConnected)?;
        if relay.subscribe(self.namespace.clone(), mailbox.into()) {
            Ok(())
        } else {
            Err(TransportError::NotConnected)
        }
    }

    fn signal_unsubscribe(&self, mailbox: &str) {
        if let Some(relay) = &self.relay {
            relay.unsubscribe(self.namespace.clone(), mailbox.into());
        }
    }

    fn signal_put(
        &self,
        mailbox: &str,
        blob: &str,
        kind: PutKind,
        ttl_sec: u32,
    ) -> Result<(), TransportError> {
        let relay = self.relay.as_ref().ok_or(TransportError::NotConnected)?;
        let kind = match kind {
            PutKind::Sig => SignalKind::Live,
            PutKind::Msg => SignalKind::Stored,
        };
        if relay.publish(
            self.namespace.clone(),
            mailbox.into(),
            blob.into(),
            kind,
            ttl_sec,
        ) {
            Ok(())
        } else {
            Err(TransportError::NotConnected)
        }
    }
}

struct Quiet;

impl Notifier for Quiet {
    fn notify(&self, _notification: Notification) {}
}

pub(super) fn start(
    root: &Path,
    namespace: String,
    store: Arc<dyn PrivateProfileSecureStoreCallbacks>,
    relay: Option<Arc<dyn PrivateRelayCallbacks>>,
    notifier: Option<Arc<dyn Notifier>>,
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
    let secure = Arc::new(ProfileSecrets {
        namespace,
        store,
        relay_enabled: relay.is_some(),
    });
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
        transport: Arc::new(ProfileTransport {
            namespace: context.clone(),
            relay,
        }),
        clock: Arc::new(SystemClock),
        notifier: notifier.unwrap_or_else(|| Arc::new(Quiet)),
        entropy: Box::new(OsEntropy),
    };
    PrivcordEngine::start_with_ports(ports, &context, Arc::new(Mutex::new(None)), Some(secure))
}
