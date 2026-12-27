package com.duochat.app.rustcore

import uniffi.privcord_ffi.NotifierCallbacks
import uniffi.privcord_ffi.PrivcordEngine
import uniffi.privcord_ffi.PrivateProfileSecureStoreCallbacks
import uniffi.privcord_ffi.PrivateRelayCallbacks
import uniffi.privcord_ffi.serverVerifyPrivateProfile

/**
 * Open only the chosen profile's database. The saved proof identifies the local namespace.
 * The socket adapter still verifies a fresh challenge before using membership credentials.
 * Catalogs saved before enrollment proofs were stored can open offline.
 */
internal fun AndroidPrivateProfile.openEngine(
    dataDir: String,
    credentials: PrivateProfileSecureStoreCallbacks,
    relay: PrivateRelayCallbacks,
    notifier: NotifierCallbacks,
): PrivcordEngine {
    val proof = enrollmentProof()
        ?: return PrivcordEngine.startOfflinePrivateProfile(dataDir, namespace, credentials)
    check(serverVerifyPrivateProfile(proof.anchorKey, proof.challenge, proof.network, proof.signedCapabilities) == namespace) {
        "Private profile enrollment could not be verified."
    }
    return PrivcordEngine.startPrivateRelayProfile(dataDir, proof, credentials, relay, notifier)
}
