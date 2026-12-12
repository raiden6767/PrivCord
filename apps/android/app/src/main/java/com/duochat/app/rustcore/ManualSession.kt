package com.duochat.app.rustcore

/** One code exchange owns its early frames even after another exchange starts. */
internal class ManualSession<T : Any>(peerCardAtStart: String?) {
    lateinit var transport: T
    var peerCard = peerCardAtStart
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
