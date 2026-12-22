package com.duochat.app.ui

/** Unsaved edits only, kept in memory across chat navigation and isolated by account. */
class PendingDrafts {
    data class Edit(val text: String, val base: String?, val conflict: Boolean)
    private val texts = mutableMapOf<Pair<String, String>, Edit>()
    private val revisions = mutableMapOf<Pair<String, String>, Long>()
    private var nextRevision = 0L
    fun revision(account: String, chat: String): Long? = revisions[account to chat]
    fun claim(account: String, chat: String): Long {
        return (++nextRevision).also { revisions[account to chat] = it }
    }
    fun get(account: String, chat: String): Edit? = texts[account to chat]
    fun put(account: String, chat: String, text: String, base: String? = null, conflict: Boolean = false): Long {
        val key = account to chat
        texts[key] = Edit(text, base, conflict)
        return claim(account, chat)
    }
    /** An asynchronous save only clears the exact edit it persisted, never a newer edit. */
    fun saved(account: String, chat: String, text: String, revision: Long? = null) {
        val key = account to chat
        if (texts[key]?.text == text && (revision == null || revisions[key] == revision)) texts.remove(key)
    }
    /** Only update metadata for the local edit that this response belongs to. */
    fun updateBase(account: String, chat: String, text: String, base: String?, conflict: Boolean, revision: Long? = null) {
        val key = account to chat
        if (texts[key]?.text == text && (revision == null || revisions[key] == revision)) texts[key] = Edit(text, base, conflict)
    }
    fun clear() { texts.clear(); revisions.clear() }
}

/** A retried CAS may be refused because our earlier write already took effect. */
internal fun draftWasApplied(accepted: Boolean?, current: String?, pending: String): Boolean =
    accepted != null && current != null && (accepted || current == pending)
