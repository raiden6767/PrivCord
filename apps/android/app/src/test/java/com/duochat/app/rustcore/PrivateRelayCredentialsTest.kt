package com.duochat.app.rustcore

import android.app.Application
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import okhttp3.HttpUrl.Companion.toHttpUrl
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey

@RunWith(AndroidJUnit4::class)
@Config(sdk = [35], application = Application::class)
class PrivateRelayCredentialsTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val prefs = context.getSharedPreferences("privcord_private_membership_v1", Context.MODE_PRIVATE)
    private val keys = mutableMapOf<String, SecretKey>()
    private val firstScope = "private-v1-" + "a".repeat(64)
    private val secondScope = "private-v1-" + "b".repeat(64)
    private val first = "https://relay-a.invalid".toHttpUrl()
    private val second = "https://relay-b.invalid:8443".toHttpUrl()
    private val firstToken = "a".repeat(32)
    private val secondToken = "b".repeat(512)

    private fun store(namespace: String) = PrivateRelayCredentials(context, namespace, keys::get) { alias ->
        keys.getOrPut(alias) { KeyGenerator.getInstance("AES").apply { init(256) }.generateKey() }
    }

    @Test
    fun tokensSurviveReopenAndRotateWithinOneProfileAndOrigin() {
        val a = store(firstScope)
        val b = store(secondScope)
        assertNull(a.load(first))
        assertTrue(keys.isEmpty())
        assertTrue(a.save(first, firstToken))
        assertTrue(a.save(second, secondToken))
        assertTrue(b.save(first, secondToken))
        assertEquals(firstToken, store(firstScope).load("https://RELAY-A.invalid:443/".toHttpUrl()))
        assertEquals(secondToken, a.load(second))
        assertEquals(secondToken, b.load(first))
        assertNull(b.load(second))
        assertEquals(2, keys.size)
        assertTrue(prefs.all.values.none { it == firstToken || it == secondToken })

        assertFalse(a.save(first, "x".repeat(31)))
        assertFalse(a.save(first, "x".repeat(513)))
        assertFalse(a.save(first, "x".repeat(31) + "\n"))
        assertEquals(firstToken, a.load(first))
        assertTrue(a.save(first, secondToken))
        assertEquals(secondToken, a.load(first))
        assertTrue(a.remove(first))
        assertNull(a.load(first))
        assertEquals(secondToken, a.load(second))
        assertEquals(secondToken, b.load(first))
    }

    @Test
    fun swappedCiphertextAndUnavailableKeysCannotExposeAToken() {
        val a = store(firstScope)
        assertTrue(a.save(first, firstToken))
        val firstField = prefs.all.keys.single()
        val firstCiphertext = prefs.getString(firstField, null)
        assertTrue(a.save(second, secondToken))
        val secondField = prefs.all.keys.single { it != firstField }
        assertTrue(prefs.edit().putString(secondField, firstCiphertext).commit())
        assertNull(a.load(second))
        assertEquals(firstCiphertext, prefs.getString(secondField, null))
        assertEquals(firstToken, a.load(first))
        keys.clear()
        assertNull(a.load(first))
        assertTrue(keys.isEmpty())
        assertEquals(firstCiphertext, prefs.getString(firstField, null))
        assertThrows(IllegalArgumentException::class.java) { a.load("http://relay-a.invalid".toHttpUrl()) }
        assertThrows(IllegalArgumentException::class.java) { a.load("https://relay-a.invalid/other".toHttpUrl()) }
        assertThrows(IllegalArgumentException::class.java) { store("main") }
    }
}
