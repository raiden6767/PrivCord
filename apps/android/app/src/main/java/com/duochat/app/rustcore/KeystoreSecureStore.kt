package com.duochat.app.rustcore

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import uniffi.privcord_ffi.DatabaseKeyRead
import uniffi.privcord_ffi.PrivateProfileSecureStoreCallbacks
import uniffi.privcord_ffi.SecureStoreCallbacks
import java.io.File
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal fun getOrCreateAndroidAesKey(alias: String): SecretKey {
    val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    (ks.getKey(alias, null) as? SecretKey)?.let { return it }
    val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
    gen.init(
        KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build(),
    )
    return gen.generateKey()
}

/**
 * Where the Rust engine keeps the identity's private scalars (64 bytes). They are encrypted with an AES-GCM key that never
 * leaves the Android Keystore; only the ciphertext is stored (in app-private preferences). [slot] names both the key and
 * the preferences file, so a throwaway instance (the probe) never shares anything with the real one.
 */
class KeystoreSecureStore(context: Context, private val slot: String) : SecureStoreCallbacks {
    private val app = context.applicationContext
    private val prefsName = "rust_secure_$slot"
    private val prefs = app.getSharedPreferences(prefsName, Context.MODE_PRIVATE)
    private val alias = "duochat_rust_$slot"

    /**
     * null only when there is no identity, or it can never be read again. A Keystore that is busy or failing right now
     * (at boot, say) gives an empty array, which the engine reads as "unavailable": it does not start, and "Try again"
     * opens the account. Returning null there showed the setup screen, and creating an identity on it overwrote the
     * real one.
     */
    override fun loadIdentity(): ByteArray? {
        val stored = prefs.getString("identity", null) ?: return null
        return try {
            val raw = Base64.decode(stored, Base64.NO_WRAP)
            if (raw.size <= 12 + 16) return null
            val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            // Reading never creates a key: a missing Keystore key means the identity is gone for good.
            val secret = ks.getKey(alias, null) as? SecretKey ?: return null
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, secret, GCMParameterSpec(128, raw, 0, 12))
            cipher.doFinal(raw, 12, raw.size - 12)
        } catch (gone: android.security.keystore.KeyPermanentlyInvalidatedException) {
            null
        } catch (gone: java.security.UnrecoverableKeyException) {
            null
        } catch (gone: javax.crypto.AEADBadTagException) {
            null
        } catch (gone: IllegalArgumentException) {
            null // the stored text is not base64: it can never be read
        } catch (busy: Exception) {
            ByteArray(0)
        }
    }

    override fun saveIdentity(secrets: ByteArray): Boolean = runCatching {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateAndroidAesKey(alias))
        val out = cipher.iv + cipher.doFinal(secrets)
        prefs.edit().putString("identity", Base64.encodeToString(out, Base64.NO_WRAP)).commit()
    }.getOrDefault(false)

    internal fun hasSavedIdentity(): Boolean = prefs.contains("identity")

    internal fun eraseIdentityKey(): Boolean = runCatching {
        KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.deleteEntry(alias)
        prefs.edit().remove("identity").commit()
    }.getOrDefault(false)

    override fun deleteIdentity() {
        prefs.edit().remove("identity").commit()
        runCatching { KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.deleteEntry(alias) }
    }

    /*
     * The database key (SQLCipher) lives in its own Keystore key and preference, so deleting the identity can never
     * make the database unreadable. Only wiping the app's data (or the emergency erase, which deletes the database
     * too) removes it.
     */
    private val dbAlias = "${alias}_database"

    /**
     * Only a key that is not there, or can never be read again, is [DatabaseKeyRead.Missing] (the engine then sets the
     * old database aside and starts a new one). Anything that may pass (the Keystore busy or failing right now) is
     * [DatabaseKeyRead.Unavailable]: the engine does not start and nothing is replaced, so "Try again" can still open
     * the chats.
     */
    override fun loadDatabaseKey(): DatabaseKeyRead {
        val stored = prefs.getString("database", null) ?: return DatabaseKeyRead.Missing
        return try {
            val raw = Base64.decode(stored, Base64.NO_WRAP)
            if (raw.size <= 12 + 16) return DatabaseKeyRead.Missing
            val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            // Reading never creates a key: a missing Keystore key means this one is gone for good.
            val secret = ks.getKey(dbAlias, null) as? SecretKey ?: return DatabaseKeyRead.Missing
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, secret, GCMParameterSpec(128, raw, 0, 12))
            DatabaseKeyRead.Found(cipher.doFinal(raw, 12, raw.size - 12))
        } catch (gone: android.security.keystore.KeyPermanentlyInvalidatedException) {
            DatabaseKeyRead.Missing
        } catch (gone: java.security.UnrecoverableKeyException) {
            DatabaseKeyRead.Missing
        } catch (gone: javax.crypto.AEADBadTagException) {
            DatabaseKeyRead.Missing
        } catch (gone: IllegalArgumentException) {
            DatabaseKeyRead.Missing // the stored text is not base64: it can never be read
        } catch (busy: Exception) {
            DatabaseKeyRead.Unavailable
        }
    }

    /** Crypto-erasure of the database key (emergency erase, after the database file is deleted). */
    fun deleteDatabaseKey() {
        prefs.edit().remove("database").commit()
        runCatching { KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.deleteEntry(dbAlias) }
    }

    override fun saveDatabaseKey(key: ByteArray): Boolean = runCatching {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateAndroidAesKey(dbAlias))
        val out = cipher.iv + cipher.doFinal(key)
        prefs.edit().putString("database", Base64.encodeToString(out, Base64.NO_WRAP)).commit()
    }.getOrDefault(false)

    internal fun removeEmptyPreferences() {
        check(prefs.all.isEmpty())
        app.deleteSharedPreferences(prefsName)
    }
}

/** One private profile's identity and SQLCipher key entries. */
internal class PrivateProfileKeystore(context: Context, private val namespace: String) : PrivateProfileSecureStoreCallbacks {
    init {
        require(profileNamespace.matches(namespace))
    }

    private val store = KeystoreSecureStore(context, "$SLOT_PREFIX$namespace")

    private fun matchingStore(requested: String): KeystoreSecureStore {
        require(requested == namespace)
        return store
    }

    override fun loadIdentity(namespace: String): ByteArray? {
        val scoped = matchingStore(namespace)
        return scoped.loadIdentity() ?: if (scoped.hasSavedIdentity()) ByteArray(0) else null
    }
    override fun saveIdentity(namespace: String, secrets: ByteArray) = matchingStore(namespace).saveIdentity(secrets)
    override fun deleteIdentity(namespace: String) = matchingStore(namespace).deleteIdentity()
    override fun loadDatabaseKey(namespace: String) = matchingStore(namespace).loadDatabaseKey()
    override fun saveDatabaseKey(namespace: String, key: ByteArray) = matchingStore(namespace).saveDatabaseKey(key)

    /** The diagnostics own this random slot and its temporary database. */
    internal fun removeProbeSlot() {
        store.deleteIdentity()
        store.deleteDatabaseKey()
        store.removeEmptyPreferences()
    }

    companion object {
        private const val SLOT_PREFIX = "profile_"
        private const val ALIAS_PREFIX = "duochat_rust_${SLOT_PREFIX}"
        private const val PREFS_PREFIX = "rust_secure_${SLOT_PREFIX}"
        private const val NAMESPACE = "private-v1-[0-9a-f]{64}"
        private val profileNamespace = Regex(NAMESPACE)
        private val profileAlias = Regex("${ALIAS_PREFIX}${NAMESPACE}(?:_database)?")
        private val profilePreference = Regex("(${PREFS_PREFIX}${NAMESPACE})\\.xml(?:\\.bak)?")

        /** Discover profile slots independently of the catalog, including leftovers from a partial erase. */
        fun eraseAll(context: Context): Boolean {
            val keysRemoved = runCatching {
                val keys = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
                keys.aliases().toList().filter(profileAlias::matches).map { alias ->
                    runCatching { keys.deleteEntry(alias) }.isSuccess
                }.all { it }
            }.getOrDefault(false)
            val preferencesRemoved = runCatching {
                val directory = File(context.applicationInfo.dataDir, "shared_prefs")
                if (!directory.exists()) return@runCatching true
                checkNotNull(directory.list())
                    .mapNotNull { profilePreference.matchEntire(it)?.groupValues?.get(1) }
                    .distinct()
                    .map { name -> runCatching { context.deleteSharedPreferences(name) }.getOrDefault(false) }
                    .all { it }
            }.getOrDefault(false)
            return keysRemoved && preferencesRemoved
        }
    }
}
