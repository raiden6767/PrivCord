package com.duochat.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class MentionTypingTest {
    private val amal = MentionChoice("a".repeat(64), "Amal")
    private val anu = MentionChoice("b".repeat(64), "Anu Lee")
    private val sam = MentionChoice("c".repeat(64), "Sam")
    private val all = listOf(amal, anu, sam)

    @Test
    fun `an at sign at the end starts a query, anywhere else it does not`() {
        assertEquals("", mentionQuery("@"))
        assertEquals("Am", mentionQuery("hi @Am"))
        assertEquals("Anu L", mentionQuery("hi @Anu L"))
        assertNull(mentionQuery("mail me at a@b"))
        assertNull(mentionQuery("hello"))
        assertTrue(mentionSuggestions(mentionQuery("@Amal hi there")!!, all).isEmpty())
    }

    @Test
    fun `members are offered by prefix first and nobody once nothing fits`() {
        assertEquals(all, mentionSuggestions("", all))
        assertEquals(listOf(amal, anu, sam), mentionSuggestions("a", all))
        assertEquals(listOf(anu), mentionSuggestions("lee", all))
        assertTrue(mentionSuggestions("zzz", all).isEmpty())
    }

    @Test
    fun `choosing a member replaces what was typed and the result is sent as a mention`() {
        val text = applyMention("hi @Am", amal)
        assertEquals("hi @Amal ", text)
        assertEquals("hi @[Amal](${amal.uid}) ", encodeMentions(text, all))
        assertEquals("@Anu Lee ", applyMention("@", anu))
    }
}
