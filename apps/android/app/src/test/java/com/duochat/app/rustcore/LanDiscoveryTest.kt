package com.duochat.app.rustcore

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LanDiscoveryTest {
    @Test fun discoveryStaysAvailableUntilEveryExpectedAddressConnects() {
        val expected = setOf("me.laptop", "me.tablet")
        assertFalse(allLanPeersConnected(expected, setOf("me.laptop")))
        assertFalse(allLanPeersConnected(expected, setOf("me.laptop", "me.old-phone")))
        assertTrue(allLanPeersConnected(expected, expected))
        assertFalse(allLanPeersConnected(expected, setOf("me.tablet")))
    }

    @Test fun anUnknownRosterDoesNotCountAsConnected() {
        assertFalse(allLanPeersConnected(emptySet(), emptySet()))
        assertFalse(allLanPeersConnected(emptySet(), setOf("me.laptop")))
    }
}
