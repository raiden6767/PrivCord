package com.duochat.app.rustcore

import org.junit.Assert.assertEquals
import org.junit.Test

class ManualSessionTest {
    @Test
    fun confirmedConnectionsKeepSeparatePeersAndOrderedFrames() {
        val first = ManualSession<String>("one")
        val second = ManualSession<String>("two")
        val events = mutableListOf<String>()
        val deliver: (String, String) -> Unit = { peer, data -> events.add("$peer/$data") }
        first.frame("early", true, deliver)
        first.bind("A", { events.add("A/up") }, deliver)
        second.frame("waiting", true, deliver)
        first.frame("still here", false, deliver)
        second.bind("B", { events.add("B/up") }, deliver)
        first.frame("late", false, deliver)
        second.frame("live", false, deliver)
        assertEquals(listOf("A/up", "A/early", "A/still here", "B/up", "B/waiting", "A/late", "B/live"), events)
    }

    @Test
    fun obsoleteCallbacksAreIgnoredAndPendingFramesAreBounded() {
        val session = ManualSession<String>(null)
        val frames = mutableListOf<String>()
        val receive: (String, String) -> Unit = { _, data -> frames.add(data) }
        session.frame("old", false, receive)
        repeat(25) { session.frame(it.toString(), true, receive) }
        session.bind("A", {}, receive)
        assertEquals((0 until 20).map { it.toString() }, frames)
    }
}
