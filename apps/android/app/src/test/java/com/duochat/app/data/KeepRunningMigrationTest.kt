package com.duochat.app.data

import org.json.JSONObject
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class KeepRunningMigrationTest {
    @Test
    fun `settings saved before the marker are switched on once`() {
        assertTrue(keepRunningFrom(JSONObject().put("keepRunning", false)))
        assertTrue(keepRunningFrom(JSONObject()))
    }

    @Test
    fun `a choice made after the marker is kept`() {
        assertFalse(keepRunningFrom(JSONObject().put("keepRunning", false).put("bgDefaultOn", true)))
        assertTrue(keepRunningFrom(JSONObject().put("keepRunning", true).put("bgDefaultOn", true)))
    }
}
