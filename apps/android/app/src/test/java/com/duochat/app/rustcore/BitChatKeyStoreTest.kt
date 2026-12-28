package com.duochat.app.rustcore

import android.app.Application
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config

@RunWith(AndroidJUnit4::class)
@Config(sdk = [35], application = Application::class)
class BitChatKeyStoreTest {
    @Test
    fun `an unreadable saved BitChat identity is preserved`() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val saved = context.getSharedPreferences("rust_secure_bitchat_v1", Context.MODE_PRIVATE)
        assertTrue(saved.edit().putString("identity", "unreadable ciphertext").commit())

        assertNull(BitChatKeyStore(context).loadBitchatIdentity())

        assertEquals("unreadable ciphertext", saved.getString("identity", null))
    }

    @Test
    fun `erasing an unused BitChat slot needs no Keystore access`() {
        assertTrue(BitChatKeyStore.erase(ApplicationProvider.getApplicationContext<Context>()))
    }
}
