package com.duochat.app.rustcore

import android.content.Context
import java.security.SecureRandom
import uniffi.privcord_ffi.BitChatGroup
import uniffi.privcord_ffi.BitChatGroupCallbacks
import uniffi.privcord_ffi.BitChatKeyCallbacks
import uniffi.privcord_ffi.BitChatSession

/** BitChat's X25519 private key and Ed25519 seed share a sealed slot dedicated to BitChat. */
internal class BitChatKeyStore(context: Context) : BitChatKeyCallbacks {
    private val store = KeystoreSecureStore(context, SLOT)

    override fun loadBitchatIdentity(): ByteArray? = synchronized(lock) {
        runCatching {
            if (store.hasSavedIdentity()) {
                val saved = store.loadIdentity() ?: return@runCatching null
                return@runCatching if (saved.size == KEY_BYTES) saved else {
                    saved.fill(0)
                    null
                }
            }
            val fresh = ByteArray(KEY_BYTES).also(SecureRandom()::nextBytes)
            if (store.saveIdentity(fresh)) fresh else {
                fresh.fill(0)
                null
            }
        }.getOrNull()
    }

    companion object {
        private const val SLOT = "bitchat_v1"
        private const val KEY_BYTES = 64
        private val lock = Any()

        /** Open a disabled session with the device's sealed BitChat identity. Call off the UI thread. */
        fun open(context: Context, nickname: String): BitChatSession =
            BitChatSession.openWithGroups(nickname, BitChatKeyStore(context), BitChatGroupStore(context))

        fun savedGroups(context: Context, nickname: String): List<BitChatGroup> {
            if (!BitChatGroupStore(context).hasSavedGroups()) return emptyList()
            val session = open(context, nickname)
            return try {
                session.listGroups()
            } finally {
                session.close()
            }
        }

        fun erase(context: Context): Boolean = synchronized(lock) {
            val store = KeystoreSecureStore(context, SLOT)
            val identityErased = !store.hasSavedIdentity() || store.eraseIdentityKey()
            val peersErased = BitChatSavedPeers.erase(context)
            val groupsErased = BitChatGroupStore(context).erase()
            identityErased && peersErased && groupsErased
        }
    }
}

/** One sealed snapshot includes active group keys and recorded removals. */
private class BitChatGroupStore(context: Context) : BitChatGroupCallbacks {
    private val store = KeystoreSecureStore(context, "bitchat_groups_v1")
    private val openedGeneration = synchronized(lock) { generation }

    fun hasSavedGroups(): Boolean = synchronized(lock) { store.hasSavedIdentity() }

    override fun loadBitchatGroups(): ByteArray? = synchronized(lock) {
        store.loadIdentity() ?: if (store.hasSavedIdentity()) ByteArray(0) else null
    }

    override fun saveBitchatGroups(snapshot: ByteArray): Boolean = synchronized(lock) {
        try {
            openedGeneration == generation && snapshot.size <= 450 * 1024 && store.saveIdentity(snapshot)
        } finally {
            snapshot.fill(0)
        }
    }

    fun erase(): Boolean = synchronized(lock) {
        generation++
        !store.hasSavedIdentity() || store.eraseIdentityKey()
    }

    companion object {
        private val lock = Any()
        private var generation = 0L
    }
}
