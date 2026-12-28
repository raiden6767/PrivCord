package com.duochat.app.rustcore

import android.content.Context
import com.duochat.app.ble.AndroidMeshRadio
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.privcord_ffi.BitChatDeliveryReceipt
import uniffi.privcord_ffi.BitChatGroup
import uniffi.privcord_ffi.BitChatGroupInvite
import uniffi.privcord_ffi.BitChatGroupMessage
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

    suspend fun start() {
        session.setEnabled(true)
        live = true
        radio.startBitChat()
    }

    fun stop() {
        live = false
        radio.stop()
        links.clear()
        announcement = null
        try {
            session.setEnabled(false)
        } finally {
            session.close()
        }
    }

    data class Update(
        val messages: List<BitChatNearbyMessage> = emptyList(),
        val peers: List<BitChatNearbyPeer> = emptyList(),
        val receipts: List<BitChatDeliveryReceipt> = emptyList(),
        val privateWriteFailed: Boolean = false,
        val groups: List<BitChatGroup> = emptyList(),
        val invites: List<BitChatGroupInvite> = emptyList(),
        val groupMessages: List<BitChatGroupMessage> = emptyList(),
        val groupStoragePending: Boolean = false,
    )

    suspend fun poll(): Update {
        if (!active()) return Update()
        check(radio.bitChatRunning())
        val update = withContext(Dispatchers.Default) {
            val messages = session.pollNearbyMessages()
            Update(
                messages = messages,
                peers = session.listPeerDetails(),
                receipts = session.drainDeliveryReceipts(),
                groups = session.listGroups(),
                invites = session.listGroupInvites(),
                groupMessages = session.drainGroupMessages(),
                groupStoragePending = session.groupStoragePending(),
            )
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

    suspend fun createGroup(name: String, peers: List<String>): String {
        check(active())
        return withContext(Dispatchers.IO) { session.createGroup(name, peers) }
    }

    fun groupMembership(group: String) =
        if (active()) session.groupMembership(group) else null

    suspend fun addGroupMember(group: String, peer: String) {
        check(active())
        withContext(Dispatchers.IO) { session.addGroupMember(group, peer) }
    }

    suspend fun removeGroupMember(group: String, fingerprint: String) {
        check(active())
        withContext(Dispatchers.IO) { session.removeGroupMember(group, fingerprint) }
    }

    fun inviteTargets(group: String): List<String> =
        if (active()) session.groupInviteTargets(group) else emptyList()

    fun queueGroupInvites(group: String, peers: List<String>): Int {
        if (!active()) return 0
        return peers.count { peer -> runCatching { session.inviteGroupPeer(group, peer) }.isSuccess }
    }

    fun canSendGroup(): Boolean = active() && links.isNotEmpty()

    suspend fun acceptGroup(invite: BitChatGroupInvite): Boolean {
        if (!active()) return false
        return withContext(Dispatchers.IO) {
            session.acceptGroup(invite.group.id, invite.token)
            true
        }
    }

    fun sendGroup(group: String, text: String): String? {
        if (!canSendGroup()) return null
        val id = session.sendGroupText(group, text)
        return id.takeIf { broadcast() }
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
