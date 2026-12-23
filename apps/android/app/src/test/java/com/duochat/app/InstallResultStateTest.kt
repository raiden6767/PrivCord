package com.duochat.app

import android.content.pm.PackageInstaller
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class InstallResultStateTest {
    @Test fun terminalResultsAreNotOverwrittenByStaleSessions() {
        val state = InstallResultState()
        state.beginDownload()
        assertFalse(state.accepts(12))
        state.beginSession(13)
        assertFalse(state.finish(12, "old"))
        assertTrue(state.finish(13, "installed"))
        assertFalse(state.accepts(13))
        assertEquals("installed", state.terminalMessage)
        state.beginDownload()
        assertNull(state.terminalMessage)
        assertFalse(state.accepts(13))
        state.beginSession(14)
        assertTrue(state.accepts(14))
    }

    @Test fun failuresGiveActionableMessages() {
        assertTrue(installerTerminalMessage(PackageInstaller.STATUS_FAILURE_ABORTED).contains("cancelled"))
        assertTrue(installerTerminalMessage(PackageInstaller.STATUS_FAILURE_STORAGE).contains("storage"))
        assertTrue(installerTerminalMessage(PackageInstaller.STATUS_FAILURE_BLOCKED).contains("blocked"))
        assertEquals("Update installed.", installerTerminalMessage(PackageInstaller.STATUS_SUCCESS))
    }
}
