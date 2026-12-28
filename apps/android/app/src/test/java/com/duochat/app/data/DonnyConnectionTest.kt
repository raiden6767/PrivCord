package com.duochat.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class DonnyConnectionTest {
    @Test
    fun roundTripsSettingsWithoutPrintingTheKey() {
        val connection = requireNotNull(DonnyConnection.configure("https://provider.test/v1/", "model", "secret"))
        assertEquals("https://provider.test/v1", connection.endpoint)
        assertEquals(connection, DonnyConnection.fromJson(connection.toJson()))
        assertFalse(connection.toString().contains("secret"))
    }

    @Test
    fun onlyReusesTheKeyForTheSameEndpoint() {
        val saved = DonnyConnection.configure("https://provider.test/v1", "model", "secret")
        assertEquals("secret", DonnyConnection.configure("https://provider.test/v1/", "another", "", saved)?.apiKey)
        assertEquals("", DonnyConnection.configure("https://another.test/v1", "model", "", saved)?.apiKey)
    }

    @Test
    fun rejectsInsecureOrCredentialBearingEndpoints() {
        assertNotNull(DonnyConnection.configure("http://127.0.0.1:11434/v1", "local-model", ""))
        assertNull(DonnyConnection.configure("http://provider.test/v1", "model", "secret"))
        assertNull(DonnyConnection.configure("https://user:pass@provider.test/v1", "model", ""))
        assertNull(DonnyConnection.configure("https://provider.test/v1?token=secret", "model", ""))
        assertNull(DonnyConnection.configure("https://provider.test/v1", "", ""))
    }
}
