package com.duochat.app.data

internal data class MentionChoice(val uid: String, val label: String)

private val accountId = Regex("[a-f0-9]{64}")
private val marker = Regex("""@\[([^\]\r\n]+)\]\(([a-f0-9]{64})\)""")

internal fun mentionChoices(members: List<MemberView>): List<MentionChoice> {
    val labels = members.filter { accountId.matches(it.uid) }.map { member ->
        val name = member.name.replace(Regex("[\\[\\]\\r\\n]"), " ").trim().ifEmpty { "Member" }
        val end = name.offsetByCodePoints(0, minOf(48, name.codePointCount(0, name.length)))
        MentionChoice(member.uid, name.substring(0, end))
    }
    return labels.map { choice ->
        if (labels.count { it.label == choice.label } > 1) choice.copy(label = "${choice.label} #${choice.uid.take(8)}")
        else choice
    }
}

internal fun encodeMentions(text: String, choices: List<MentionChoice>): String {
    if ('@' !in text || choices.isEmpty()) return text
    val byLabel = choices.associate { it.label to it.uid }
    val alternatives = byLabel.keys.sortedByDescending { it.length }.joinToString("|", transform = Regex::escape)
    val pattern = Regex("""(^|[^\p{L}\p{N}_@])@($alternatives)(?![\p{L}\p{N}_])""")
    return pattern.replace(text) { match ->
        val (_, boundary, label) = match.groupValues
        "$boundary@[$label](${byLabel.getValue(label)})"
    }
}

internal fun displayMentions(text: String, own: String? = null): Pair<String, Boolean> {
    var mentionsMe = false
    val display = marker.replace(text) { match ->
        val (_, label, uid) = match.groupValues
        if (uid == own) mentionsMe = true
        "@$label"
    }
    return display to mentionsMe
}

private val typingMention = Regex("""(^|\s)@([^@\[\]\r\n]{0,48})$""")

/** What follows an "@" at the end of what is being typed (null when there is none), so members can be offered. */
internal fun mentionQuery(text: String): String? = typingMention.find(text)?.groupValues?.get(2)

/** Members whose label starts with the query first, then those that contain it; nothing once it matches no one. */
internal fun mentionSuggestions(query: String, choices: List<MentionChoice>, limit: Int = 5): List<MentionChoice> {
    val q = query.lowercase()
    val (starts, others) = choices.filter { q in it.label.lowercase() }.partition { it.label.lowercase().startsWith(q) }
    return (starts + others).take(limit)
}

/** The text with the "@query" being typed at its end replaced by the chosen member. */
internal fun applyMention(text: String, choice: MentionChoice): String {
    val match = typingMention.find(text) ?: return text
    return text.substring(0, match.range.first) + match.groupValues[1] + "@${choice.label} "
}
