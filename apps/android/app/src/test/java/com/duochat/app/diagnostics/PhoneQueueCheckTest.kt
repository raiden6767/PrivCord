package com.duochat.app.diagnostics

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class PhoneQueueCheckTest {
    @Test fun distinguishesQueueAcceptanceRejectionAndTimeout() = runBlocking {
        assertEquals(Outcome.PASSED, checkPhoneQueue(1_000) { true })
        assertEquals(Outcome.FAILED, checkPhoneQueue(1_000) { false })
        assertEquals(Outcome.TIMED_OUT, checkPhoneQueue(30) { awaitCancellation() })
    }

    @Test(expected = CancellationException::class)
    fun cancelledRunIsNotMistakenForATimeout() = runBlocking<Unit> {
        checkPhoneQueue(1_000) { throw CancellationException("Stopped test") }
    }
}
