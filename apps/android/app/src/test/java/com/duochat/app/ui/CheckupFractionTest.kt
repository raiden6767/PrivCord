package com.duochat.app.ui

import org.junit.Test
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue

class CheckupFractionTest {
    @Test fun emptyListIsZeroNotNaN() {
        assertEquals(0f, checkupFraction(0, 0), 0f)
        assertTrue(checkupFraction(3, 0).isFinite())
    }
    @Test fun normalAndClamped() {
        assertEquals(0.5f, checkupFraction(2, 4), 0f)
        assertEquals(1f, checkupFraction(9, 4), 0f)
    }
}
