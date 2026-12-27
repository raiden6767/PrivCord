package com.duochat.app.rustcore

import android.content.Context
import java.security.SecureRandom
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
            BitChatSession.openWithPrivate(nickname, BitChatKeyStore(context))

        fun erase(context: Context): Boolean = synchronized(lock) {
            val store = KeystoreSecureStore(context, SLOT)
            val identityErased = !store.hasSavedIdentity() || store.eraseIdentityKey()
            val peersErased = BitChatSavedPeers.erase(context)
            identityErased && peersErased
        }
    }
}
