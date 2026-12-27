package com.duochat.app.rustcore

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.json.JSONObject

internal fun bitChatName(value: String): String {
    val clean = value.filterNot { it.isISOControl() || Character.getType(it) == Character.FORMAT.toInt() }.trim()
    return clean.substring(0, clean.offsetByCodePoints(0, minOf(40, clean.codePointCount(0, clean.length))))
}

internal fun mergeBitChatPeers(saved: Map<String, String>, recent: Map<String, String>): Map<String, String> {
    val peers = LinkedHashMap(saved)
    for ((id, name) in recent) {
        if (!Regex("[0-9a-f]{16}").matches(id)) continue
        val label = bitChatName(name).ifBlank { peers[id] ?: "" }
        peers.remove(id)
        peers[id] = label
    }
    return peers.entries.toList().takeLast(100).associate { it.toPair() }
}

internal class BitChatSavedPeers(
    private val loadRecord: () -> ByteArray?,
    private val saveRecord: (ByteArray) -> Boolean,
) {
    constructor(context: Context) : this(KeystoreSecureStore(context, SLOT))

    private constructor(store: KeystoreSecureStore) : this(
        { store.loadIdentity().also { check(it != null || !store.hasSavedIdentity()) } },
        store::saveIdentity,
    )

    private fun read(): Map<String, String>? {
        val bytes = try {
            loadRecord() ?: return emptyMap()
        } catch (_: Exception) {
            return null
        }
        return try {
            val json = JSONObject(bytes.toString(Charsets.UTF_8))
            mergeBitChatPeers(emptyMap(), json.keys().asSequence().associateWith { json.getString(it) })
        } catch (_: Exception) {
            null
        } finally {
            bytes.fill(0)
        }
    }

    fun load(): Map<String, String> = synchronized(lock) { read().orEmpty() }

    fun remember(recent: Map<String, String>): Map<String, String>? = synchronized(lock) {
        val before = read() ?: return@synchronized null
        val after = mergeBitChatPeers(before, recent)
        if (after.entries.toList() == before.entries.toList()) return@synchronized after
        val bytes = JSONObject(after).toString().toByteArray(Charsets.UTF_8)
        try {
            after.takeIf {
                if (saveRecord(bytes)) {
                    changes.value++
                    true
                } else false
            }
        } finally {
            bytes.fill(0)
        }
    }

    companion object {
        private const val SLOT = "bitchat_saved_peers_v1"
        private val lock = Any()
        private val changes = MutableStateFlow(0L)
        val revision = changes.asStateFlow()
        fun erase(context: Context): Boolean = synchronized(lock) {
            val store = KeystoreSecureStore(context, SLOT)
            if (!store.hasSavedIdentity()) return@synchronized true
            store.eraseIdentityKey().also { if (it) changes.value++ }
        }
    }
}
