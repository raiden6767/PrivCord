package com.duochat.app.ui

/** Small in-memory queue for shares that arrive while another share is being edited or sent. */
internal class PendingShares<T>(private val capacity: Int = 5) {
    private val items = ArrayDeque<T>()
    fun offer(item: T): Boolean {
        if (items.size >= capacity) return false
        items.addLast(item)
        return true
    }
    fun next(): T? = items.removeFirstOrNull()
    fun clear() = items.clear()
}
