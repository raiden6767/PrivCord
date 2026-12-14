package com.duochat.app.data

import org.junit.Assert.assertEquals
import org.junit.Test

class EmojiTest {
    @Test
    fun `one to three emoji and nothing else are counted`() {
        assertEquals(1, emojiOnlyCount("😳"))
        assertEquals(2, emojiOnlyCount(" 😂😂 "))
        assertEquals(3, emojiOnlyCount("👍🏽❤️🎉"))
        assertEquals(1, emojiOnlyCount("👨‍👩‍👧"))
        assertEquals(1, emojiOnlyCount("🇮🇳"))
        assertEquals(2, emojiOnlyCount("🇮🇳🇯🇵"))
    }

    @Test
    fun `anything else is an ordinary message`() {
        assertEquals(0, emojiOnlyCount(""))
        assertEquals(0, emojiOnlyCount("hi 😳"))
        assertEquals(0, emojiOnlyCount("😳 😳"))
        assertEquals(0, emojiOnlyCount("😳😳😳😳"))
        assertEquals(0, emojiOnlyCount("1"))
        assertEquals(0, emojiOnlyCount("ok"))
        // Plain symbols that sit in the same Unicode blocks as emoji.
        assertEquals(0, emojiOnlyCount("⌘"))
        assertEquals(0, emojiOnlyCount("⎋"))
        assertEquals(0, emojiOnlyCount("☆"))
    }
}
