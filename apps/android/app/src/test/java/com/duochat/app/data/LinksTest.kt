package com.duochat.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class LinksTest {
    @Test
    fun `web addresses are found and the sentence punctuation after them is not part of them`() {
        val text = "see https://example.com/a?b=1, and www.example.org. ok"
        assertEquals(
            listOf("https://example.com/a?b=1", "https://www.example.org"),
            findLinks(text).map { it.url },
        )
        assertEquals("https://example.com/a?b=1", text.substring(findLinks(text)[0].start, findLinks(text)[0].end))
    }

    @Test
    fun `only http, https and www are links`() {
        assertTrue(findLinks("tel:123 intent://x javascript:alert(1) ftp://host/x file:///etc/passwd").isEmpty())
        assertTrue(findLinks("http:// or www. alone").isEmpty())
    }
}
