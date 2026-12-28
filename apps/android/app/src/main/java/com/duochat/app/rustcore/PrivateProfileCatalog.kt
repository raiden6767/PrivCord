package com.duochat.app.rustcore

import android.content.Context
import android.util.AtomicFile
import com.duochat.app.data.MyServer
import com.duochat.app.data.VerifiedPrivateRelay
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import org.json.JSONArray
import org.json.JSONObject
import uniffi.privcord_ffi.PrivateProfileProof
import java.io.File
import java.io.FileNotFoundException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal data class PrivateProfileEnrollment(val challenge: String, val signedCapabilities: String) {
    init {
        require(Regex("[0-9a-f]{32}").matches(challenge))
        require(signedCapabilities.toByteArray(Charsets.UTF_8).size in 1..MyServer.MAX_PRIVATE_PROOF_BYTES)
    }
}

internal data class AndroidPrivateProfile(
    val namespace: String,
    val origin: HttpUrl,
    val pin: String,
    val networkId: String,
    val enrollment: PrivateProfileEnrollment? = null,
) {
    init {
        require(Regex("private-v1-[0-9a-f]{64}").matches(namespace))
        require(Regex("[0-9a-f]{64}").matches(pin))
        require(Regex("[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?").matches(networkId))
        require(origin.isHttps && origin.username.isEmpty() && origin.password.isEmpty() &&
            origin.encodedPath == "/" && origin.query == null && origin.fragment == null &&
            origin.toString().length <= 300)
    }

    val bootstrap: String get() = "$origin#privcord-node=$pin"

    fun enrollmentProof(): PrivateProfileProof? = enrollment?.let {
        PrivateProfileProof(pin, networkId, it.challenge, it.signedCapabilities)
    }
}

/** Null active means an explicit public selection, or a device that has never stored a profile. */
internal data class PrivateProfileSelection(
    val profiles: List<AndroidPrivateProfile> = emptyList(),
    val active: AndroidPrivateProfile? = null,
)

/**
 * Local profile metadata and selection. An unreadable existing catalog returns null:
 * callers must stop private and public routes until it is readable, or the user explicitly resets it.
 * Tokens are stored separately and never appear in the catalog.
 */
internal class PrivateProfileCatalog(
    context: Context,
    directory: File = context.noBackupFilesDir,
    private val readKey: () -> SecretKey? = {
        KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.getKey(ALIAS, null) as? SecretKey
    },
    private val createKey: () -> SecretKey = { getOrCreateAndroidAesKey(ALIAS) },
    private val credentials: (String) -> PrivateRelayCredentials = { PrivateRelayCredentials(context, it) },
    private val probe: (String, String, Boolean) -> Pair<VerifiedPrivateRelay, PrivateProfileProof> = { address, id, tor -> PrivateRelayConnection.probe(address, id, tor) },
) {
    private val file = AtomicFile(File(directory, "private-profile-catalog"))

    fun read(): PrivateProfileSelection? = synchronized(lock) { readLocked() }

    /** Verify and remember a relay without selecting it. Call off the UI thread. */
    fun provision(bootstrap: String, networkId: String, token: String, tor: Boolean): AndroidPrivateProfile {
        require(validPrivateRelayToken(token)) { "Enter the private relay membership token." }
        val attempt = synchronized(lock) { eraseGeneration }
        val (verified, proof) = probe(bootstrap, networkId, tor)
        check(proof.anchorKey == verified.key && proof.network == verified.network)
        val profile = AndroidPrivateProfile(
            verified.profileNamespace, verified.base.toHttpUrl(), verified.key, verified.network,
            PrivateProfileEnrollment(proof.challenge, proof.signedCapabilities),
        )
        synchronized(lock) {
            check(attempt == eraseGeneration) { "Private profiles were erased while checking this relay." }
            val before = checkNotNull(readLocked()) { "Private profiles could not be opened." }
            val saved = before.profiles.firstOrNull { it.namespace == profile.namespace }
            val profiles = if (saved == null) {
                check(before.profiles.size < MAX_PROFILES) { "The private profile limit has been reached." }
                before.profiles + profile
            } else {
                check(saved.copy(enrollment = null) == profile.copy(enrollment = null)) {
                    "This profile already has a different relay origin."
                }
                before.profiles.map { if (it.namespace == profile.namespace) profile else it }
            }
            val active = if (before.active?.namespace == profile.namespace) profile else before.active
            check(writeLocked(PrivateProfileSelection(profiles, active))) { "Could not save the private profile." }
            check(credentials(profile.namespace).save(profile.origin, token)) { "Could not save the membership token." }
        }
        return profile
    }

    /** Select an existing profile, or explicitly return to the public account with null. */
    fun select(namespace: String?): Boolean = synchronized(lock) {
        val before = readLocked() ?: return@synchronized false
        val profile = if (namespace == null) null else {
            val saved = before.profiles.firstOrNull { it.namespace == namespace } ?: return@synchronized false
            if (credentials(namespace).load(saved.origin) == null) return@synchronized false
            saved
        }
        before.active == profile || writeLocked(before.copy(active = profile))
    }

    private fun readLocked(): PrivateProfileSelection? = try {
        val raw = file.openRead().use { input ->
            val buffer = ByteArray(MAX_RECORD + 1)
            var size = 0
            while (size < buffer.size) {
                val count = input.read(buffer, size, buffer.size - size)
                if (count <= 0) break
                size += count
            }
            check(size in (IV_SIZE + 17)..MAX_RECORD)
            buffer.copyOf(size)
        }
        val key = checkNotNull(readKey())
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, raw, 0, IV_SIZE))
        cipher.updateAAD(AAD)
        val clear = cipher.doFinal(raw, IV_SIZE, raw.size - IV_SIZE)
        val json = JSONObject(clear.toString(Charsets.UTF_8))
        check(json.getInt("version") == 1)
        val records = json.getJSONArray("profiles")
        check(records.length() <= MAX_PROFILES)
        val profiles = List(records.length()) { i ->
            val record = records.getJSONObject(i)
            AndroidPrivateProfile(
                record.getString("namespace"), record.getString("origin").toHttpUrl(),
                record.getString("pin"), record.getString("network"),
                if (record.has("enrollment")) record.getJSONObject("enrollment").let {
                    PrivateProfileEnrollment(it.getString("challenge"), it.getString("capabilities"))
                } else null,
            )
        }
        check(profiles.map(AndroidPrivateProfile::namespace).distinct().size == profiles.size)
        val active = if (json.isNull("active")) null else {
            val namespace = json.getString("active")
            profiles.single { it.namespace == namespace }
        }
        check(json.has("active"))
        PrivateProfileSelection(profiles, active)
    } catch (_: FileNotFoundException) {
        if (hasCatalogFile()) null else PrivateProfileSelection()
    } catch (_: Exception) {
        null
    }

    private fun hasCatalogFile(): Boolean = file.baseFile.exists() ||
        File(file.baseFile.path + ".bak").exists() || File(file.baseFile.path + ".new").exists()

    private fun writeLocked(selection: PrivateProfileSelection): Boolean = runCatching {
        val records = JSONArray()
        selection.profiles.forEach { profile ->
            val record = JSONObject().put("namespace", profile.namespace).put("origin", profile.origin.toString())
                .put("pin", profile.pin).put("network", profile.networkId)
            profile.enrollment?.let {
                record.put("enrollment", JSONObject().put("challenge", it.challenge).put("capabilities", it.signedCapabilities))
            }
            records.put(record)
        }
        val clear = JSONObject().put("version", 1).put("profiles", records)
            .put("active", selection.active?.namespace ?: JSONObject.NULL).toString().toByteArray(Charsets.UTF_8)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, createKey())
        cipher.updateAAD(AAD)
        val encrypted = cipher.iv + cipher.doFinal(clear)
        check(encrypted.size <= MAX_RECORD)
        val output = file.startWrite()
        try {
            output.write(encrypted)
            output.fd.sync()
            file.finishWrite(output)
        } catch (e: Exception) {
            file.failWrite(output)
            throw e
        }
        readLocked() == selection
    }.getOrDefault(false)

    private fun eraseLocked(): Boolean {
        eraseGeneration++
        val keyRemoved = runCatching {
            KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.deleteEntry(ALIAS)
        }.isSuccess
        val dataRemoved = runCatching {
            file.delete()
            !hasCatalogFile()
        }.getOrDefault(false)
        return keyRemoved && dataRemoved
    }

    companion object {
        fun eraseAll(context: Context): Boolean = synchronized(lock) {
            val catalogRemoved = PrivateProfileCatalog(context).eraseLocked()
            val credentialsRemoved = PrivateRelayCredentials.eraseAll(context)
            catalogRemoved && credentialsRemoved
        }

        private const val MAX_PROFILES = 16
        private const val IV_SIZE = 12
        private const val MAX_RECORD = 160_000
        private const val ALIAS = "duochat_private_profile_catalog"
        private val AAD = "privcord-private-profile-catalog-v1".toByteArray(Charsets.UTF_8)
        private val lock = Any()
        private var eraseGeneration = 0L
    }
}
