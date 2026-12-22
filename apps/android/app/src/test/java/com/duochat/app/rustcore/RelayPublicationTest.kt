package com.duochat.app.rustcore

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RelayPublicationTest {
    @Test
    fun retryKeepsIdentityAndNeverExtendsTheOriginalDeadline() {
        val put = RelayPublication("box", "data", true, 10, 30_000L)
        val original = put.id
        assertSame(put, put.scheduleRetry(1_000L))
        assertEquals(4_000L, put.retryAt)
        assertSame(put, put.scheduleRetry(26_999L))
        assertEquals(29_999L, put.retryAt)
        assertEquals(original, put.id)
        assertNull(put.scheduleRetry(27_000L))
        assertNull(put.scheduleRetry(31_000L))
    }

    @Test
    fun detectsClockRollbackButNotSleepOrOrdinaryTick() {
        assertFalse(relayClockMovedBack(100_000, 1_000, 160_000, 61_000))
        assertFalse(relayClockMovedBack(100_000, 1_000, 102_000, 3_000))
        assertTrue(relayClockMovedBack(100_000, 1_000, 90_000, 3_000))
    }

    @Test
    fun changingWallClockCannotDelayTheLocalPublicationExpiry() {
        val expiry = 31_000L
        val protocolAt = 1_000_000L
        assertEquals(expiry, relayWakeAt(1_000L, 0L, protocolAt, expiry))
        // Clock jumps backwards: the protocol deadline is later, but the local queue still expires on time.
        assertEquals(expiry, relayWakeAt(2_000L, -3_600_000L, protocolAt, expiry))
        assertEquals(2_000L, relayWakeAt(2_000L, 3_600_000L, protocolAt, expiry))
    }
}
