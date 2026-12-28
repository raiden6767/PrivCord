//! OS credential storage for an isolated private profile.

use privcord_domain::codec::hex;
use privcord_ffi::{DatabaseKeyRead, PrivateProfileSecureStoreCallbacks, PrivcordEngine};
use std::{fs, path::Path, sync::Arc};

const SERVICE: &str = "com.duochat.desktop.private-profiles";

struct ProfileKeyring {
    namespace: String,
    identity: keyring::Entry,
    database: keyring::Entry,
}

impl ProfileKeyring {
    fn new(namespace: String) -> Option<Self> {
        let hash = namespace.strip_prefix("private-v1-")?;
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return None;
        }
        Some(Self {
            identity: keyring::Entry::new(SERVICE, &format!("engine-{namespace}-identity")).ok()?,
            database: keyring::Entry::new(SERVICE, &format!("engine-{namespace}-database")).ok()?,
            namespace,
        })
    }

    fn remove_probe_entries(&self) -> bool {
        let removed = [&self.identity, &self.database].map(|entry| {
            matches!(
                entry.delete_credential(),
                Ok(()) | Err(keyring::Error::NoEntry)
            )
        });
        removed.into_iter().all(|ok| ok)
    }
}

impl PrivateProfileSecureStoreCallbacks for ProfileKeyring {
    fn load_identity(&self, namespace: String) -> Option<Vec<u8>> {
        if namespace != self.namespace {
            return Some(Vec::new());
        }
        match self.identity.get_secret() {
            Ok(bytes) => Some(bytes),
            Err(keyring::Error::NoEntry) => None,
            // The core treats a non-64-byte identity as unavailable.
            Err(_) => Some(Vec::new()),
        }
    }

    fn save_identity(&self, namespace: String, secrets: Vec<u8>) -> bool {
        namespace == self.namespace && self.identity.set_secret(&secrets).is_ok()
    }

    fn delete_identity(&self, namespace: String) {
        if namespace == self.namespace {
            let _ = self.identity.delete_credential();
        }
    }

    fn load_database_key(&self, namespace: String) -> DatabaseKeyRead {
        if namespace != self.namespace {
            return DatabaseKeyRead::Unavailable;
        }
        match self.database.get_secret() {
            Ok(key) => DatabaseKeyRead::Found { key },
            Err(keyring::Error::NoEntry) => DatabaseKeyRead::Missing,
            Err(_) => DatabaseKeyRead::Unavailable,
        }
    }

    fn save_database_key(&self, namespace: String, key: Vec<u8>) -> bool {
        namespace == self.namespace && self.database.set_secret(&key).is_ok()
    }
}

fn probe_namespace() -> Result<String, &'static str> {
    let id =
        privcord_desktop_host::sealed_file::new_key().ok_or("Could not make a probe namespace.")?;
    Ok(format!("private-v1-{}", hex(&id)))
}

fn inspect_profile<T>(
    root: &Path,
    keys: Arc<ProfileKeyring>,
    inspect: impl FnOnce(&PrivcordEngine) -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    let path = root
        .to_str()
        .ok_or("The profile probe path is not valid UTF-8.")?;
    let engine =
        PrivcordEngine::start_offline_private_profile(path.into(), keys.namespace.clone(), keys)
            .map_err(|_| "Could not open the offline profile with the OS credential store.")?;
    let result = inspect(&engine);
    engine
        .shutdown()
        .map_err(|_| "Could not close the offline profile.")?;
    result
}

fn check_isolation(
    root: &Path,
    sender: Arc<ProfileKeyring>,
    recipient: Arc<ProfileKeyring>,
) -> Result<(), &'static str> {
    const MESSAGE: &str = "Offline diagnostic";
    let (card, recipient_uid) = inspect_profile(root, recipient.clone(), |engine| {
        engine
            .create_identity()
            .map_err(|_| "Could not make a recipient identity.")?;
        let card = engine
            .own_card(Some("Private probe recipient".into()))
            .map_err(|_| "Could not read the recipient contact card.")?;
        let uid = engine
            .snapshot()
            .ok()
            .and_then(|state| state.own_uid)
            .ok_or("Could not read the recipient identity.")?;
        Ok((card, uid))
    })?;
    let sender_uid = inspect_profile(root, sender.clone(), |engine| {
        engine
            .create_identity()
            .map_err(|_| "Could not make a sender identity.")?;
        let peer = engine
            .add_contact(card, true)
            .map_err(|_| "Could not add the probe contact.")?;
        engine
            .send_message(peer, MESSAGE.into(), None)
            .map_err(|_| "Could not queue the probe message.")?;
        let snapshot = engine
            .snapshot()
            .map_err(|_| "Could not read queued probe messages.")?;
        if snapshot.queued != 1 {
            return Err("The sender did not keep its probe message in the offline queue.");
        }
        snapshot
            .own_uid
            .ok_or("Could not read the sender identity.")
    })?;
    if sender_uid == recipient_uid {
        return Err("The profiles share an identity.");
    }
    inspect_profile(root, sender, |engine| {
        let state = engine
            .snapshot()
            .map_err(|_| "Could not read the reopened sender.")?;
        if state.own_uid.as_deref() != Some(sender_uid.as_str())
            || state.queued != 1
            || !state
                .conversations
                .iter()
                .flat_map(|chat| &chat.messages)
                .any(|message| message.text == MESSAGE)
        {
            return Err("The reopened sender did not retain its identity and queued message.");
        }
        Ok(())
    })?;
    inspect_profile(root, recipient, |engine| {
        let state = engine
            .snapshot()
            .map_err(|_| "Could not read the reopened recipient.")?;
        if state.own_uid.as_deref() != Some(recipient_uid.as_str())
            || state.queued != 0
            || !state.conversations.is_empty()
        {
            return Err("The reopened recipient did not retain its separate offline state.");
        }
        Ok(())
    })
}

/// Exercises the OS store and real offline engines with throwaway profiles.
pub(crate) fn run_probe(cache: &Path) -> Result<(), &'static str> {
    let sender = Arc::new(
        ProfileKeyring::new(probe_namespace()?).ok_or("Could not open a probe credential slot.")?,
    );
    let recipient = Arc::new(
        ProfileKeyring::new(probe_namespace()?).ok_or("Could not open a probe credential slot.")?,
    );
    fs::create_dir_all(cache).map_err(|_| "Could not open the diagnostics cache.")?;
    let root = cache.join(format!("probe-{}", sender.namespace));
    fs::create_dir(&root).map_err(|_| "Could not create a temporary profile directory.")?;
    let result = check_isolation(&root, sender.clone(), recipient.clone());
    let removed = [
        sender.remove_probe_entries(),
        recipient.remove_probe_entries(),
        fs::remove_dir_all(root).is_ok(),
    ];
    result?;
    if removed.into_iter().all(|ok| ok) {
        Ok(())
    } else {
        Err("Could not remove all temporary profile data.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_keys() -> Arc<ProfileKeyring> {
        fn entry() -> keyring::Entry {
            keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()))
        }
        Arc::new(ProfileKeyring {
            namespace: probe_namespace().expect("probe namespace"),
            identity: entry(),
            database: entry(),
        })
    }

    #[test]
    fn a_profile_refuses_every_operation_with_another_namespace() {
        let profile = mock_keys();
        let other = probe_namespace().expect("second namespace");
        assert!(profile.save_identity(profile.namespace.clone(), vec![1; 64]));
        assert!(profile.save_database_key(profile.namespace.clone(), vec![2; 32]));

        assert_eq!(profile.load_identity(other.clone()), Some(vec![]));
        assert!(!profile.save_identity(other.clone(), vec![3; 64]));
        profile.delete_identity(other.clone());
        assert_eq!(
            profile.load_database_key(other.clone()),
            DatabaseKeyRead::Unavailable
        );
        assert!(!profile.save_database_key(other, vec![4; 32]));
        assert_eq!(
            profile.load_identity(profile.namespace.clone()),
            Some(vec![1; 64])
        );
        assert_eq!(
            profile.load_database_key(profile.namespace.clone()),
            DatabaseKeyRead::Found { key: vec![2; 32] }
        );
    }

    #[test]
    fn the_desktop_credentials_and_offline_queue_reopen_in_separate_profiles() {
        let cache = std::env::temp_dir().join(probe_namespace().expect("temporary namespace"));
        fs::create_dir(&cache).expect("temporary profile directory");
        let result = check_isolation(&cache, mock_keys(), mock_keys());
        fs::remove_dir_all(cache).expect("remove temporary profile directory");
        assert_eq!(result, Ok(()));
    }
}
