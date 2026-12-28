package com.duochat.app.data

import org.junit.Assert.assertEquals
import org.junit.Test

class TransportModeTest {
    @Test
    fun internetAndLanPermissionsAreIndependent() {
        val expected = mapOf(
            TransportMode.AUTOMATIC to (true to true),
            TransportMode.BLUETOOTH_ONLY to (false to false),
            TransportMode.OFFLINE_ONLY to (false to true),
            TransportMode.INTERNET_ONLY to (true to false),
            TransportMode.BATTERY_SAVER to (true to true),
            TransportMode.PRIVATE_NETWORK to (false to false),
        )
        assertEquals(expected, TransportMode.entries.associateWith { it.allowsInternet to it.allowsLan })
    }

    @Test
    fun batterySaverPausesPassiveBluetooth() {
        val enabled = TransportMode.entries.filter { it.allowsPassiveBluetooth }
        assertEquals(
            listOf(TransportMode.AUTOMATIC, TransportMode.BLUETOOTH_ONLY, TransportMode.OFFLINE_ONLY),
            enabled,
        )
    }
}
