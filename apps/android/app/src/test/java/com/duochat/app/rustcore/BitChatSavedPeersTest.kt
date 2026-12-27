package com.duochat.app.rustcore

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

class BitChatSavedPeersTest {
    @Test
    fun profileNameFitsTheAnnouncementAndKeepsCompleteUnicodeCharacters() {
        assertEquals("Alex", bitChatName(" \u202eAlex\n "))
        assertEquals("🌿".repeat(40), bitChatName("🌿".repeat(60)))
    }

    @Test
    fun rediscoveryUsesTheSameIdAndKeepsTheLastKnownName() {
        val id = "0123456789abcdef"
        val saved = mergeBitChatPeers(emptyMap(), mapOf(id to "Alex"))
        assertEquals(saved, mergeBitChatPeers(saved, mapOf(id to "", "bad-id" to "Ignored")))
        assertEquals(mapOf(id to "New name"), mergeBitChatPeers(saved, mapOf(id to "New name")))
    }

    @Test
    fun reopeningTheStoreFindsThePeerAndUnreadableDataSurvives() {
        val id = "0123456789abcdef"
        var disk: ByteArray? = null
        fun open() = BitChatSavedPeers({ disk?.copyOf() }) { data -> disk = data.copyOf(); true }
        assertEquals(mapOf(id to "Alex"), open().remember(mapOf(id to "Alex")))
        assertEquals(mapOf(id to "Alex"), open().load())
        disk = "unreadable".toByteArray()
        assertNull(open().remember(mapOf(id to "New name")))
        assertEquals("unreadable", disk?.decodeToString())
    }

    @Test
    fun savedPeersAreBoundedAndRecentConversationsRemain() {
        val known = (0 until 100).associate { it.toString(16).padStart(16, '0') to "Peer $it" }
        val next = mergeBitChatPeers(known, mapOf("f".repeat(16) to "Newest"))
        assertEquals(100, next.size)
        assertFalse(next.containsKey("0".repeat(16)))
        assertEquals("Newest", next["f".repeat(16)])
    }
}
