package com.duochat.app.rustcore

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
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
}
