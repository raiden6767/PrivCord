package com.duochat.app.rustcore

import android.content.Context
import android.util.Base64
import okhttp3.HttpUrl
import java.security.KeyStore
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Stores a profile's relay credentials independently of its identity and database keys. */
internal class PrivateRelayCredentials(
    context: Context,
    private val namespace: String,
    private val readKey: (String) -> SecretKey? = { alias ->
        KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.getKey(alias, null) as? SecretKey
    },
    private val createKey: (String) -> SecretKey = ::getOrCreateAndroidAesKey,
) {
    init {
        require(Regex("private-v1-[0-9a-f]{64}").matches(namespace))
    }

    private val prefs = context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
    private val alias = "$KEY_PREFIX$namespace"

    private fun location(origin: HttpUrl): Pair<String, ByteArray> {
        require(origin.isHttps && origin.username.isEmpty() && origin.password.isEmpty() &&
            origin.encodedPath == "/" && origin.query == null && origin.fragment == null)
        val binding = "$alias\u0000$origin".toByteArray(Charsets.UTF_8)
        val field = Base64.encodeToString(MessageDigest.getInstance("SHA-256").digest(binding), Base64.NO_WRAP)
        return "$namespace:$field" to binding
    }

    fun save(origin: HttpUrl, token: String): Boolean {
        val (field, binding) = location(origin)
        if (!validPrivateRelayToken(token)) return false
        return synchronized(lock) {
            runCatching {
                val cipher = Cipher.getInstance("AES/GCM/NoPadding")
                cipher.init(Cipher.ENCRYPT_MODE, createKey(alias))
                cipher.updateAAD(binding)
                val raw = cipher.iv + cipher.doFinal(token.toByteArray(Charsets.US_ASCII))
                prefs.edit().putString(field, Base64.encodeToString(raw, Base64.NO_WRAP)).commit()
            }.getOrDefault(false)
        }
    }

    fun load(origin: HttpUrl): String? {
        val (field, binding) = location(origin)
        return synchronized(lock) {
            runCatching {
                val stored = prefs.getString(field, null) ?: return@synchronized null
                if (stored.length > MAX_ENCODED_TOKEN) return@synchronized null
                val raw = Base64.decode(stored, Base64.NO_WRAP)
                if (raw.size !in (IV_BYTES + TAG_BYTES + 32)..(IV_BYTES + TAG_BYTES + 512)) return@synchronized null
                val key = readKey(alias) ?: return@synchronized null
                val cipher = Cipher.getInstance("AES/GCM/NoPadding")
                cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, raw, 0, IV_BYTES))
                cipher.updateAAD(binding)
                cipher.doFinal(raw, IV_BYTES, raw.size - IV_BYTES)
                    .toString(Charsets.US_ASCII).takeIf(::validPrivateRelayToken)
            }.getOrNull()
        }
    }

    fun remove(origin: HttpUrl): Boolean {
        val (field, _) = location(origin)
        return synchronized(lock) { prefs.edit().remove(field).commit() }
    }

    fun connection(bootstrap: String, networkId: String): PrivateRelayConnection =
        PrivateRelayConnection(bootstrap, networkId, namespace, ::load)

    /** Erase the token key and every relay entry for this one profile. */
    fun eraseProfile(): Boolean = synchronized(lock) {
        val keyRemoved = runCatching {
            KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.deleteEntry(alias)
        }.isSuccess
        val valuesRemoved = runCatching {
            val fields = prefs.all.keys.filter { it.startsWith("$namespace:") }
            prefs.edit().apply { fields.forEach { remove(it) } }.commit()
        }.getOrDefault(false)
        keyRemoved && valuesRemoved
    }

    companion object {
        private const val PREFS = "privcord_private_membership_v1"
        private const val KEY_PREFIX = "duochat_private_membership_"
        private const val IV_BYTES = 12
        private const val TAG_BYTES = 16
        private const val MAX_ENCODED_TOKEN = 720 // Base64 of a 512-byte token plus the IV and tag.
        private val lock = Any()

        /** Remove every membership ciphertext and its Keystore key during emergency erase. */
        fun eraseAll(context: Context): Boolean = synchronized(lock) {
            val keysRemoved = runCatching {
                val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
                val aliases = ks.aliases().toList().filter { it.startsWith(KEY_PREFIX) }
                var success = true
                for (alias in aliases) {
                    if (!runCatching { ks.deleteEntry(alias) }.isSuccess) success = false
                }
                success
            }.getOrDefault(false)
            val valuesRemoved = runCatching {
                context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().clear().commit()
            }.getOrDefault(false)
            keysRemoved && valuesRemoved
        }
    }
}

internal fun validPrivateRelayToken(value: String): Boolean =
    value.length in 32..512 && value.all { it in '!'..'~' }
