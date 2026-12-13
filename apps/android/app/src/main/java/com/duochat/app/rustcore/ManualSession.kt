package com.duochat.app.rustcore

/** One code exchange owns its early frames even after another exchange starts. */
internal class ManualSession<T : Any>(peerCardAtStart: String?) {
    lateinit var transport: T
    @Volatile var peerCard = peerCardAtStart
        private set
    private var confirming = false

    // Reserve the card before WebRTC can call onOpen. A rejected SDP frees the slot for a retry.
    @Synchronized
    fun beginAnswer(card: String) {
        check(peerCard == null && bound == null) { "This connection is not waiting for an answer." }
        peerCard = card
    }

    @Synchronized
    fun rejectAnswer() {
        if (bound == null) peerCard = null
    }

    @Synchronized
    fun beginConfirmation(): Boolean {
        if (confirming || bound != null || peerCard == null) return false
        confirming = true
        return true
    }

    @Synchronized
    fun retryConfirmation() { confirming = false }

    @Volatile var bound: String? = null
        private set
    private val pending = ArrayDeque<String>()

    @Synchronized
    fun frame(data: String, pendingOwner: Boolean, deliver: (String, String) -> Unit) {
        val peer = bound
        if (peer != null) deliver(peer, data)
        else if (pendingOwner && pending.size < 20) pending.addLast(data)
    }

    @Synchronized
    fun bind(peer: String, opened: () -> Unit, deliver: (String, String) -> Unit) {
        check(bound == null)
        bound = peer
        opened()
        while (pending.isNotEmpty()) deliver(peer, pending.removeFirst())
    }
}
