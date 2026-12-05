package com.duochat.app.data

import com.duochat.app.signaling.SignalingStatus
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ConnectionStageTest {
    private val base = StageFacts(false, false, false, SignalingStatus.ONLINE, 0, false)
    private fun at(f: StageFacts) = connectionStage(f, "Ann")

    @Test fun walksFromNothingToConnected() {
        assertEquals(0, at(base).step)
        assertEquals("Looking for Ann", at(base.copy(connecting = true, attempts = 1)).label)
        assertEquals("Setting up a secure line", at(base.copy(connecting = true, attempts = 1, sawPeerReply = true)).label)
        assertEquals(3, at(base.copy(connected = true)).step)
    }

    @Test fun namesWhoIsWaitedForAndWhyNothingHappensWithoutTheService() {
        assertEquals("Waiting for Ann to accept", at(base.copy(awaitingAcceptance = true)).label)
        assertTrue(at(base.copy(signaling = SignalingStatus.IDLE, attempts = 2)).label.contains("connection service"))
    }

    @Test fun connectedWinsOverEverythingElse() {
        assertEquals(3, at(base.copy(connected = true, awaitingAcceptance = true, signaling = SignalingStatus.ERROR)).step)
    }
}
