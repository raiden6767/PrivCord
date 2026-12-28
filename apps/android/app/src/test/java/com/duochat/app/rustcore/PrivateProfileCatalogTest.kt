package com.duochat.app.rustcore

import android.app.Application
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.duochat.app.data.VerifiedPrivateRelay
import com.duochat.app.data.TransportMode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import uniffi.privcord_ffi.PrivateProfileProof
import java.io.File
import java.io.IOException
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey

@RunWith(AndroidJUnit4::class)
@Config(sdk = [35], application = Application::class)
class PrivateProfileCatalogTest {
    @get:Rule val files = TemporaryFolder()
    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val tokens = mutableMapOf<String, SecretKey>()
    private var catalogKey: SecretKey? = null
    private val first = VerifiedPrivateRelay(
        "https://relay-a.invalid", "ca".repeat(32), "orchard", "private-v1-" + "ab".repeat(32),
    )
    private val second = VerifiedPrivateRelay(
        "https://relay-b.invalid:8443", "db".repeat(32), "orchard", "private-v1-" + "cd".repeat(32),
    )
    private val token = "membership-fixture-token-0123456789"

    private fun key() = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()

    private fun tokensFor(namespace: String) = PrivateRelayCredentials(context, namespace, tokens::get) {
        tokens.getOrPut(it, ::key)
    }

    private fun proof(relay: VerifiedPrivateRelay, challenge: String = "f".repeat(32)) =
        relay to PrivateProfileProof(relay.key, relay.network, challenge, """{"signature":"fixture"}""")

    private fun catalog(probe: (String, String, Boolean) -> Pair<VerifiedPrivateRelay, PrivateProfileProof>) = PrivateProfileCatalog(
        context, files.root, { catalogKey }, { catalogKey ?: key().also { catalogKey = it } }, ::tokensFor, probe,
    )

    @Test
    fun startupRequiresAgreementBetweenSavedSelectionAndTransportMode() {
        val store = catalog { _, _, _ -> proof(first) }
        val profile = store.provision(first.base, "orchard", token, tor = false)
        val publicSelection = store.read()
        assertNull(resolvePrivateProfile(publicSelection, TransportMode.AUTOMATIC))
        assertThrows(IllegalStateException::class.java) {
            resolvePrivateProfile(publicSelection, TransportMode.PRIVATE_NETWORK)
        }
        assertTrue(store.select(profile.namespace))
        val privateSelection = store.read()
        assertEquals(profile, resolvePrivateProfile(privateSelection, TransportMode.PRIVATE_NETWORK))
        assertThrows(IllegalStateException::class.java) {
            resolvePrivateProfile(privateSelection, TransportMode.AUTOMATIC)
        }
        assertThrows(IllegalStateException::class.java) { resolvePrivateProfile(null, TransportMode.AUTOMATIC) }
        assertThrows(IllegalStateException::class.java) { resolvePrivateProfile(null, TransportMode.PRIVATE_NETWORK) }
    }

    @Test
    fun verifiedSetupAndSelectionStaySeparateAcrossReopen() {
        val store = catalog { address, network, tor ->
            assertTrue(tor)
            assertEquals("orchard", network)
            when (address) {
                first.base -> proof(first)
                second.base -> proof(second)
                else -> throw IOException("Wrong relay")
            }
        }
        assertEquals(PrivateProfileSelection(), store.read())
        assertFalse(store.select(first.profileNamespace))
        assertThrows(IOException::class.java) { store.provision("wrong", "orchard", token, tor = true) }
        assertTrue(tokens.isEmpty())
        assertNull(catalogKey)
        val a = store.provision(first.base, "orchard", token, tor = true)
        val b = store.provision(second.base, "orchard", token, tor = true)
        assertNull(store.read()?.active)
        assertTrue(store.select(a.namespace))
        assertEquals(PrivateProfileSelection(listOf(a, b), a), catalog { _, _, _ -> error("Read must be offline") }.read())
        val path = File(files.root, "private-profile-catalog")
        assertFalse(path.readBytes().toString(Charsets.UTF_8).contains(token))
        assertFalse(path.readBytes().toString(Charsets.UTF_8).contains(first.base))
        assertEquals(token, tokensFor(a.namespace).load(a.origin))
        assertNull(tokensFor(a.namespace).load(b.origin))
        assertTrue(tokensFor(b.namespace).remove(b.origin))
        assertFalse(store.select(b.namespace))
        assertEquals(a, store.read()?.active)
        assertTrue(store.select(null))
        assertEquals(PrivateProfileSelection(listOf(a, b), null), catalog { _, _, _ -> error("Read must be offline") }.read())
    }

    @Test
    fun reenrollmentUpdatesProofWithoutChangingSelectionOrOrigin() {
        var nonce = "a".repeat(32)
        val store = catalog { address, _, _ ->
            proof(if (address == first.base) first else first.copy(base = second.base), nonce)
        }
        val original = store.provision(first.base, "orchard", token, tor = false)
        assertTrue(store.select(original.namespace))
        nonce = "b".repeat(32)
        val current = store.provision(first.base, "orchard", token, tor = false)
        assertEquals(current, store.read()?.active)
        assertEquals(nonce, store.read()?.active?.enrollmentProof()?.challenge)
        assertThrows(IllegalStateException::class.java) { store.provision(second.base, "orchard", token, tor = false) }
        assertEquals(current, store.read()?.active)
    }

    @Test
    fun unreadableCatalogCannotSilentlySelectPublicOrReplaceProfiles() {
        val store = catalog { _, _, _ -> proof(first) }
        val saved = store.provision(first.base, "orchard", token, tor = false)
        assertTrue(store.select(saved.namespace))
        val path = File(files.root, "private-profile-catalog")
        val disk = path.readBytes()
        val available = catalogKey
        catalogKey = null
        assertNull(store.read())
        assertFalse(store.select(null))
        assertThrows(IllegalStateException::class.java) { store.provision(first.base, "orchard", token, tor = false) }
        assertTrue(disk.contentEquals(path.readBytes()))
        catalogKey = available
        assertEquals(saved, store.read()?.active)
    }
}
