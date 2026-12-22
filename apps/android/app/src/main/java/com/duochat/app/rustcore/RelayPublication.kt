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

/** Convert the protocol's absolute wall-clock wake into the monotonic clock used by local publication deadlines. */
internal fun relayWakeAt(elapsedNow: Long, wallNow: Long, protocolAt: Long?, publicationAt: Long?): Long? {
    val protocolWake = protocolAt?.let { elapsedNow + (it - wallNow).coerceAtLeast(0L) }
    return listOfNotNull(protocolWake, publicationAt).minOrNull()
}

/** Detect a wall-clock rollback relative to the monotonic clock; a long sleep alone is not a rollback. */
internal fun relayClockMovedBack(wallBefore: Long, elapsedBefore: Long, wallNow: Long, elapsedNow: Long): Boolean =
    wallNow - wallBefore < elapsedNow - elapsedBefore - 10_000L
