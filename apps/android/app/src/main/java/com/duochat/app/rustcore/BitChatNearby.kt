package com.duochat.app.rustcore

import android.content.Context
import com.duochat.app.ble.AndroidMeshRadio
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.privcord_ffi.BitChatDeliveryReceipt
import uniffi.privcord_ffi.BitChatNearbyMessage
import uniffi.privcord_ffi.BitChatNearbyPeer
import uniffi.privcord_ffi.BitChatSession

/** Foreground transport for public and directed BitChat packets. All radio calls run on the main thread. */
internal class BitChatNearby(context: Context, private val session: BitChatSession, private val allowed: () -> Boolean) {
    private val links = LinkedHashMap<String, ULong>()
    private var nextLink = 0UL
    private var live = false
    private var announcement: ByteArray? = null
    private val radio = AndroidMeshRadio.bitChat(context, object : AndroidMeshRadio.BitChatListener {
        override fun onLinkUp(link: String) {
            if (!active()) return
            links[link] = ++nextLink
            sendAnnouncement(link)
        }

        override fun onLinkDown(link: String) {
            links.remove(link)?.let { session.closeBleLink(it) }
        }

        override fun onChunk(link: String, bytes: ByteArray): Boolean =
            active() && links[link]?.let { session.pushBleChunk(it, bytes) } == true
    }, ::active)

    private fun active() = live && allowed()

    private fun sendAnnouncement(link: String) {
        announcement?.let { radio.sendBitChat(link, it) }
    }

    fun start() {
        session.setEnabled(true)
        live = true
        radio.startBitChat()
    }

    fun stop() {
        live = false
        radio.stop()
        links.clear()
        announcement = null
        session.close()
    }

    data class Update(
        val messages: List<BitChatNearbyMessage> = emptyList(),
        val peers: List<BitChatNearbyPeer> = emptyList(),
        val receipts: List<BitChatDeliveryReceipt> = emptyList(),
        val privateWriteFailed: Boolean = false,
    )

    suspend fun poll(): Update {
        if (!active()) return Update()
        check(radio.bitChatRunning())
        val update = withContext(Dispatchers.Default) {
            val messages = session.pollNearbyMessages()
            Update(messages, session.listPeerDetails(), session.drainDeliveryReceipts())
        }
        if (!active()) return Update()
        broadcast()
        return update.copy(privateWriteFailed = !sendDirected())
    }

    fun sendPublic(text: String): Boolean {
        if (!active() || links.isEmpty()) return false
        session.sendPublicText(text)
        return broadcast()
    }

    fun sendPrivate(peer: String, text: String): String? {
        if (!active() || links.isEmpty()) return null
        val messageId = session.sendPrivateTextTracked(peer, text)
        return messageId.takeIf { sendDirected() }
    }

    private fun sendDirected(): Boolean {
        var accepted = true
        for (packet in session.drainDirectedPackets()) {
            val link = links.entries.firstOrNull { it.value == packet.linkId }?.key
            if (link == null || !radio.sendBitChat(link, packet.bytes)) accepted = false
        }
        return accepted
    }

    private fun broadcast(): Boolean {
        var textQueued = false
        for (packet in session.drainPackets()) {
            val isAnnouncement = packet[1] == 1.toByte()
            if (isAnnouncement) announcement = packet
            for (link in links.keys) {
                if (radio.sendBitChat(link, packet) && !isAnnouncement) textQueued = true
            }
        }
        return textQueued
    }
}
