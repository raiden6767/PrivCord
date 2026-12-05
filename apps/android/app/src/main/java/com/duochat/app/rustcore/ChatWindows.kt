package com.duochat.app.rustcore

import uniffi.privcord_ffi.ConversationDto

/** Reuse unchanged conversations and drop any history the engine no longer reports. */
internal fun mergeChatConversations(
    previous: List<ConversationDto>,
    updates: List<ConversationDto>,
    currentIds: Set<String>,
): List<ConversationDto> {
    val byId = previous.associateByTo(mutableMapOf()) { it.id }
    for (conversation in updates) byId[conversation.id] = conversation
    return currentIds.mapNotNull(byId::get)
}
