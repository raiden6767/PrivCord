package com.duochat.app.rustcore

import android.content.Context
import okhttp3.HttpUrl.Companion.toHttpUrl
import uniffi.privcord_ffi.NotifierCallbacks
import uniffi.privcord_ffi.PrivcordEngine
import uniffi.privcord_ffi.SignalKind
import uniffi.privcord_ffi.TransportCallbacks
import java.io.File
import java.nio.file.Files
import java.util.UUID

/**
 * Exercises the Rust engine, SQLCipher, and Android Keystore with throwaway accounts. The diagnostics also verify
 * private-profile restart and queue isolation. The app's saved accounts and routes are outside this probe.
 */
object RustEngineProbe {
    private object NoTransport : TransportCallbacks {
        override fun send(peer: String, frame: String) = false
        override fun sendRaw(link: String, frame: String) = false
        override fun close(peer: String) {}
        override fun signalAvailable() = false
        override fun signalSubscribe(mailbox: String) = false
        override fun signalUnsubscribe(mailbox: String) {}
        override fun signalPut(mailbox: String, blob: String, kind: SignalKind, ttlSec: UInt) = false
    }

    private object NoNotifier : NotifierCallbacks {
        override fun messageReceived(conversation: String, sender: String, preview: String, silent: Boolean) {}
    }

    /** "ok", or "failed at <step>: <error>". Blocking: call it off the main thread. */
    @Synchronized
    fun run(context: Context): String {
        val slot = "probe"
        val dir = File(context.noBackupFilesDir, "rust-probe").apply { mkdirs() }
        val secure = KeystoreSecureStore(context, slot)
        var step = "start"
        var engine: PrivcordEngine? = null
        return try {
            secure.deleteIdentity()
            dir.listFiles()?.forEach { it.delete() }
            engine = PrivcordEngine.start(File(dir, "probe.db").path, "duo", secure, NoTransport, NoNotifier)
            step = "create identity"
            val phrase = engine.createIdentity()
            check(phrase.trim().split(Regex("\\s+")).size == 12) { "recovery phrase is not 12 words" }
            step = "own card"
            check(engine.ownCard("Probe").isNotBlank()) { "empty card" }
            step = "snapshot"
            val uid = engine.snapshot().ownUid
            check(!uid.isNullOrEmpty()) { "no uid in snapshot" }
            step = "keystore reload"
            check(secure.loadIdentity()?.size == 64) { "identity did not round-trip through the Keystore" }
            step = "private profile storage"
            checkPrivateProfiles(context)
            step = "private relay credential storage"
            checkPrivateRelayCredentials(context)
            "ok"
        } catch (t: Throwable) {
            "failed at $step: ${t.javaClass.simpleName} ${t.message.orEmpty()}".take(160)
        } finally {
            runCatching { engine?.shutdown() }
            runCatching { engine?.close() }
            secure.deleteIdentity()
            dir.listFiles()?.forEach { it.delete() }
        }
    }

    private fun checkPrivateRelayCredentials(context: Context) {
        val namespace = "private-v1-" + (UUID.randomUUID().toString() + UUID.randomUUID().toString()).replace("-", "")
        val first = "https://probe-a.invalid".toHttpUrl()
        val second = "https://probe-b.invalid".toHttpUrl()
        val token = UUID.randomUUID().toString()
        val store = PrivateRelayCredentials(context, namespace)
        try {
            check(store.save(first, token))
            check(PrivateRelayCredentials(context, namespace).load(first) == token)
            check(store.load(second) == null)
        } finally {
            check(store.eraseProfile())
        }
        check(store.load(first) == null)
    }

    private fun checkPrivateProfiles(context: Context) {
        fun namespace() = "private-v1-" + (UUID.randomUUID().toString() + UUID.randomUUID().toString()).replace("-", "")
        val first = namespace()
        val second = namespace()
        val firstStore = PrivateProfileKeystore(context, first)
        val secondStore = PrivateProfileKeystore(context, second)
        val root = Files.createTempDirectory(context.cacheDir.toPath(), "private-profile-probe-").toFile()
        val message = "Offline diagnostic"
        fun <T> withProfile(scope: String, store: PrivateProfileKeystore, inspect: (PrivcordEngine) -> T): T =
            PrivcordEngine.startOfflinePrivateProfile(root.path, scope, store).use {
                try {
                    inspect(it)
                } finally {
                    it.shutdown()
                }
            }
        try {
            val (recipientCard, recipientUid) = withProfile(second, secondStore) {
                it.createIdentity()
                it.ownCard("Private probe recipient") to checkNotNull(it.snapshot().ownUid)
            }
            val senderUid = withProfile(first, firstStore) {
                it.createIdentity()
                val peer = it.addContact(recipientCard, true)
                it.sendMessage(peer, message, null)
                val snapshot = it.snapshot()
                check(snapshot.queued == 1UL)
                checkNotNull(snapshot.ownUid)
            }
            check(senderUid != recipientUid)
            withProfile(first, firstStore) {
                val snapshot = it.snapshot()
                check(snapshot.ownUid == senderUid && snapshot.queued == 1UL)
                check(snapshot.conversations.single().messages.single().text == message)
            }
            withProfile(second, secondStore) {
                val snapshot = it.snapshot()
                check(snapshot.ownUid == recipientUid && snapshot.queued == 0UL)
                check(snapshot.conversations.isEmpty())
            }
        } finally {
            root.deleteRecursively()
            runCatching { firstStore.removeProbeSlot() }
            runCatching { secondStore.removeProbeSlot() }
        }
    }
}
