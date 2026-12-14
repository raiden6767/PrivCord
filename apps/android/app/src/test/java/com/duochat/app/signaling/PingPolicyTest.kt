package com.duochat.app.signaling

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PingPolicyTest {
    private val hour = 60 * 60_000L

    @Test
    fun `an open app pings fast on any network`() {
        assertEquals(30, pingSecondsFor(screenOpen = true, unmetered = false, quietMs = 5 * hour))
        assertEquals(30, pingSecondsFor(screenOpen = true, unmetered = true, quietMs = 0))
    }

    @Test
    fun `the runner pings slower on mobile data and after a quiet hour`() {
        assertEquals(60, pingSecondsFor(false, true, 0))
        assertEquals(120, pingSecondsFor(false, false, 0))
        assertEquals(120, pingSecondsFor(false, true, hour))
        assertEquals(180, pingSecondsFor(false, false, hour))
    }

    @Test
    fun `the slowest ping stays well under typical mobile NAT timeouts`() {
        assertTrue(pingSecondsFor(false, false, 100 * hour) <= 180)
    }
}
