package com.duochat.app.rustcore

import android.app.Application
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import uniffi.privcord_ffi.DatabaseKeyRead

@RunWith(AndroidJUnit4::class)
@Config(sdk = [35], application = Application::class)
class PrivateProfileKeystoreTest {
    @Test
    fun `an unreadable saved identity is kept and reported as unavailable`() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val scope = "private-v1-" + "c".repeat(64)
        val prefs = context.getSharedPreferences("rust_secure_profile_$scope", Context.MODE_PRIVATE)
        assertTrue(prefs.edit().putString("identity", "invalid ciphertext").commit())

        assertTrue(PrivateProfileKeystore(context, scope).loadIdentity(scope)?.isEmpty() == true)
        assertEquals("invalid ciphertext", prefs.getString("identity", null))
    }

    @Test
    fun `a private keystore cannot access another namespace or the public slot`() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val own = "private-v1-" + "a".repeat(64)
        val other = "private-v1-" + "b".repeat(64)
        val store = PrivateProfileKeystore(context, own)

        assertNull(store.loadIdentity(own))
        assertSame(DatabaseKeyRead.Missing, store.loadDatabaseKey(own))
        assertThrows(IllegalArgumentException::class.java) { store.loadIdentity(other) }
        assertThrows(IllegalArgumentException::class.java) { store.saveIdentity(other, ByteArray(64)) }
        assertThrows(IllegalArgumentException::class.java) { store.deleteIdentity(other) }
        assertThrows(IllegalArgumentException::class.java) { store.loadDatabaseKey(other) }
        assertThrows(IllegalArgumentException::class.java) { store.saveDatabaseKey(other, ByteArray(32)) }
        assertThrows(IllegalArgumentException::class.java) { PrivateProfileKeystore(context, "main") }
    }
}
