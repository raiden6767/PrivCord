package com.duochat.app.diagnostics

import kotlinx.coroutines.withTimeoutOrNull

/** Distinguish a rejected diagnostic send from a send that never finished queuing. */
internal suspend fun checkPhoneQueue(timeoutMillis: Long, enqueue: suspend () -> Boolean): Outcome =
    withTimeoutOrNull(timeoutMillis) {
        if (enqueue()) Outcome.PASSED else Outcome.FAILED
    } ?: Outcome.TIMED_OUT
