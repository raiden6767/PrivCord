package com.duochat.app.data

internal data class LinkSpan(val start: Int, val end: Int, val url: String)

private val linkPattern = Regex("""(?i)\b(?:https?://|www\.)[^\s<>"']{2,2048}""")
private const val TRAILING = ".,;:!?)]}"
private val OPENERS = mapOf(')' to '(', ']' to '[', '}' to '{')

/** The web addresses in a message (http, https and "www." only), without the punctuation a sentence puts after one. */
internal fun findLinks(text: String): List<LinkSpan> = linkPattern.findAll(text).mapNotNull { match ->
    var end = match.range.last + 1
    while (end > match.range.first && text[end - 1] in TRAILING) {
        val closer = text[end - 1]
        val opener = OPENERS[closer]
        // A closing bracket that has its opener inside the address (Wikipedia's Function_(mathematics)) belongs to it.
        if (opener != null && text.substring(match.range.first, end).let { s -> s.count { it == opener } >= s.count { it == closer } }) break
        end--
    }
    val shown = text.substring(match.range.first, end)
    val url = if (shown.startsWith("www.", ignoreCase = true)) "https://$shown" else shown
    // Nothing after the scheme or "www." is not an address.
    if (url.substringAfter("://").length < 3) null else LinkSpan(match.range.first, end, url)
}.toList()
