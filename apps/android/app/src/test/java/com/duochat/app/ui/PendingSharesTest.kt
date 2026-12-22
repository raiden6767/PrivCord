package com.duochat.app.ui

import org.junit.Assert.*
import org.junit.Test

class PendingSharesTest {
    @Test fun subsequentSharesRemainInOrderWithoutReplacingTheFirst() {
        val queue = PendingShares<String>(2)
        assertTrue(queue.offer("second"))
        assertTrue(queue.offer("third"))
        assertFalse(queue.offer("fourth"))
        assertEquals("second", queue.next())
        assertTrue(queue.offer("fourth"))
        assertEquals("third", queue.next())
        assertEquals("fourth", queue.next())
        assertNull(queue.next())
    }

    @Test fun clearingTheQueueDoesNotCarryOldSharesIntoAnotherSession() {
        val queue = PendingShares<String>()
        queue.offer("old")
        queue.clear()
        assertNull(queue.next())
        assertTrue(queue.offer("new"))
        assertEquals("new", queue.next())
    }
}
