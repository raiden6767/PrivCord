package com.duochat.app.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class ChatArrivalTest {
    @Test fun deletingNewestDoesNotCreateAnArrival() {
        assertEquals(1, arrivalSuffixStart(listOf("a", "b"), listOf("a")))
    }
    @Test fun countsAllAppendedMessagesButNotOlderHistory() {
        assertEquals(1, arrivalSuffixStart(listOf("a"), listOf("a", "b", "c")))
        assertEquals(2, arrivalSuffixStart(listOf("b"), listOf("a", "b")))
    }
}
