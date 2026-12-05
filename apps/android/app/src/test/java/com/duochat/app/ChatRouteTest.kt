package com.duochat.app

import com.duochat.app.data.ChatState
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ChatRouteTest {
    @Test
    fun savedMessagesCanOpenBeforeThereAreContactsOrMessages() {
        val state = ChatState(uid = "my-account")

        assertTrue(exists(state, "chat:my-account"))
        assertFalse(exists(state, "chat:unknown-account"))
        assertFalse(exists(ChatState(), "chat:"))
    }
}
