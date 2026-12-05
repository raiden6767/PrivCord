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
