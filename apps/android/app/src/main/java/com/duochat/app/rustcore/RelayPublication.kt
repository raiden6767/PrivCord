package com.duochat.app.rustcore

import java.util.UUID

internal class RelayPublication(
    val mailbox: String,
    val blob: String,
    val live: Boolean,
    val ttlSec: Int,
    val until: Long,
) {
    // Preserve the relay's deduplication ID across retries and reconnects.
    val id: String = UUID.randomUUID().toString()
    var retryAt = 0L
        private set

    fun scheduleRetry(now: Long): RelayPublication? {
        if (now + 3_000L >= until) return null
        retryAt = now + 3_000L
        return this
    }
}
