package com.duochat.app.rustcore

import android.app.Application
import com.duochat.app.data.displayMentions
import com.duochat.app.data.ActiveInvite
import com.duochat.app.data.AnswerState
import com.duochat.app.data.BluetoothStatus
import com.duochat.app.data.ChannelView
import com.duochat.app.data.ChatMessage
import com.duochat.app.data.ChatState
import com.duochat.app.data.ChatSummary
import com.duochat.app.data.ConnectionPath
import com.duochat.app.data.ContactTrust
import com.duochat.app.data.ContactView
import com.duochat.app.data.DeliveryState
import com.duochat.app.data.EnginePhase
import com.duochat.app.data.FileMeta
import com.duochat.app.data.GroupView
import com.duochat.app.data.InviteAnswer
import com.duochat.app.data.InviteRequest
import com.duochat.app.data.LinkStatus
import com.duochat.app.data.MemberView
import com.duochat.app.data.MessageType
import com.duochat.app.data.ConnectionFacts
import com.duochat.app.data.ManualState
import com.duochat.app.data.P2PState
import com.duochat.app.data.PeerTrust
import com.duochat.app.data.diagnoseConnection
import com.duochat.app.data.TransportMode
import com.duochat.app.ble.AndroidBleEnvironment
import com.duochat.app.ble.AndroidMeshRadio
import com.duochat.app.ble.BleAvailability
import com.duochat.app.ble.BleTransport
import com.duochat.app.ble.MeshRadio
import com.duochat.app.ble.bluetoothStatusFor
import com.duochat.app.data.NetworkConfig
import com.duochat.app.data.relaysMessages
import com.duochat.app.data.hasTurn
import com.duochat.app.data.ReplyRef
import com.duochat.app.engine.SearchHit
import com.duochat.app.engine.ChatEngineApi
import com.duochat.app.engine.IncomingNotice
import com.duochat.app.engine.EngineHost
import com.duochat.app.p2p.WebRtcTransport
import com.duochat.app.p2p.iceServers
import com.duochat.app.signaling.SignalingStatus
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlin.coroutines.coroutineContext
import uniffi.privcord_ffi.AnswerState as FfiAnswerState
import uniffi.privcord_ffi.Delivery
import uniffi.privcord_ffi.EventDto
import uniffi.privcord_ffi.GameTransportCallbacks
import uniffi.privcord_ffi.LinkKind
import uniffi.privcord_ffi.LinkState
import uniffi.privcord_ffi.NotifierCallbacks
import uniffi.privcord_ffi.PathKind
import uniffi.privcord_ffi.PrivcordEngine
import uniffi.privcord_ffi.SignalKind
import uniffi.privcord_ffi.SignalKindDto
import uniffi.privcord_ffi.SnapshotDto
import uniffi.privcord_ffi.TransportCallbacks
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean

/**
 * The chat engine for the "rust" build flavor: every rule (identity, contacts, delivery, groups, files, channels,
 * backup, wipe) comes from the shared Rust engine. This class only
 *  * maps the engine's snapshot onto the screens' [ChatState],
 *  * carries out what the engine asks of the platform: WebRTC data channels for dialing ([links]) and the relay / Nostr
 *    sockets for signaling ([hub]),
 *  * turns screen actions into engine calls.
 *
 * Bluetooth links and mesh, relay signaling, and manual connection codes are supplied by Android platform adapters.
 */
internal class RustChatEngine(
    private val app: Application,
    private val scope: CoroutineScope,
    private val conversationId: String,
    private val loadPrivateProfile: suspend () -> AndroidPrivateProfile?,
    private val currentNetworkConfig: () -> NetworkConfig,
    private val publicDisplayName: () -> String,
    /** Chats this phone had muted before mutes moved into the shared engine; moved once, then cleared. */
    private val legacyMuted: () -> Set<String> = { emptySet() },
    private val clearLegacyMuted: () -> Unit = {},
    private val onNotify: (IncomingNotice) -> Unit,
    initialGroupOnly: Boolean,
) : ChatEngineApi {
    private val _state = MutableStateFlow(ChatState(groupOnly = initialGroupOnly))
    override val state: StateFlow<ChatState> = _state.asStateFlow()
    /** BLE discovery is shared hardware state: do not overlap scans for separate peers. */
    private val bluetoothAttemptBusy = AtomicBoolean(false)

    private var engine: PrivcordEngine? = null
    @Volatile private var publicProfileReady = false
    @Volatile private var privateProfileActive = false
    @Volatile private var privateRelay: PrivateRelayTransport? = null
    @Volatile private var privateRelayReady = false

    private fun networkConfig(): NetworkConfig {
        val current = currentNetworkConfig()
        return if (publicProfileReady) current else NetworkConfig.privateNetwork(current.torMode)
    }

    private fun ownName(): String = if (privateProfileActive) "" else publicDisplayName()

    private fun storeForwardAllowed(network: NetworkConfig): Boolean =
        if (privateProfileActive) privateRelayReady && currentNetworkConfig().transportMode == TransportMode.PRIVATE_NETWORK
        else network.relaysMessages && network.transportMode.allowsInternet

    /** Keep the engine's sync and media policy aligned with Android's current power and network state. */
    private val backgroundPolicyChanged: () -> Unit = {
        inbound.trySend(Inbound.RefreshBackgroundPolicy)
        Unit
    }
    @Volatile private var stopped = false
    @Volatile private var visible = false
    @Volatile private var openChat: String? = null
    private var pump: Thread? = null
    @Volatile private var closer: Thread? = null
    private var refreshJob: Job? = null
    private val refreshRequests = Channel<Unit>(Channel.CONFLATED)
    @Volatile private var last: SnapshotDto? = null

    private var chatVersions = emptyMap<String, ULong>()
    private var historyRevision = 0L
    private var earlierLimit = 0

    private suspend fun readChatWindow(e: PrivcordEngine, active: String?): SnapshotDto {
        val limit = WINDOW + earlierLimit
        val window = withContext(Dispatchers.IO) { e.chatWindow(active, limit.toUInt(), chatVersions) }
        if (chatVersions != window.versions) historyRevision++
        chatVersions = window.versions
        return window.snapshot.copy(conversations = mergeChatConversations(
            last?.conversations.orEmpty(), window.snapshot.conversations, window.versions.keys,
        ))
    }

    override suspend fun loadEarlier(conversationId: String) {
        if (openChat != conversationId) return
        earlierLimit = earlierLimit.coerceAtMost(Int.MAX_VALUE - WINDOW - EARLIER_PAGE) + EARLIER_PAGE
        requestRefresh()
    }
    private var prefs: com.duochat.app.data.Prefs = com.duochat.app.data.Prefs()
    private var meshHops: Map<String, Int> = emptyMap()
    private var zoneSent: Int? = null
    private var notice: String? = null
    private var groupOnly = initialGroupOnly
    private val secure = KeystoreSecureStore(app, "main")

    // ------------------------------------------------------------------ platform side: links and signaling

    /** Waits for the engine's answer when six words are looked up (it ends with InviteFound or InviteLookupFailed). */
    @Volatile private var lookup: CompletableDeferred<Boolean>? = null
    private val attempts = ConcurrentHashMap<String, Int>()
    private val heardFrom = ConcurrentHashMap<String, Boolean>()
    private val progress = ConcurrentHashMap<String, Float>()

    /** A file that has started to arrive but is not whole yet: shown in its chat with a progress bar. */
    private class Incoming(val conversation: String, val sender: String, val name: String, val size: Long, val since: Long = System.currentTimeMillis()) {
        /** Last time a chunk arrived: a transfer silent for a while (sender gone, e.g. in a group) is dropped. */
        @Volatile var seen: Long = since
    }
    private val incoming = ConcurrentHashMap<String, Incoming>()

    @Volatile private var manual: ManualSession<WebRtcTransport>? = null
    /**
     * Everything that flows INTO the engine from the radio links goes through this one queue, in order: link up and down and
     * every frame. Frames must reach the engine in the order they arrived (a file is chunks, the handshake is a sequence),
     * and the engine's own queue is bounded and refuses when full, so a refused call is retried rather than dropped.
     */
    private sealed class Inbound {
        class Up(val peer: String, val path: PathKind, val kind: LinkKind) : Inbound()
        class Down(val peer: String) : Inbound()
        class Frame(val peer: String, val text: String) : Inbound()
        class GameFrame(val peer: String, val reliable: Boolean, val bytes: ByteArray) : Inbound()
        class GameChannel(val peer: String, val reliable: Boolean, val open: Boolean) : Inbound()
        class RelayBlob(val mailbox: String, val blob: String) : Inbound()
        class PrivateRelayBlob(val namespace: String, val mailbox: String, val blob: String) : Inbound()
        data object RefreshBackgroundPolicy : Inbound()
        class RefreshDialPolicy(val relayChanged: Boolean = false) : Inbound()
        class MeshUp(val link: String) : Inbound()
        class MeshDown(val link: String) : Inbound()
        class MeshFrame(val link: String, val text: String) : Inbound()
    }

    private val inbound = Channel<Inbound>(Channel.UNLIMITED)
    private var inboundJob: Job? = null

    private suspend fun deliver(block: () -> Unit): Boolean {
        var busyDelay = 5L
        var remaining = 20_000L
        var failures = 0
        while (true) {
            try {
                block()
                return true
            } catch (busy: uniffi.privcord_ffi.FfiException.Busy) {
                if (remaining <= 0) return false
                val wait = minOf(busyDelay, remaining)
                delay(wait)
                remaining -= wait
                busyDelay = minOf(100L, busyDelay * 2)
            } catch (cancelled: kotlinx.coroutines.CancellationException) {
                throw cancelled
            } catch (t: Throwable) {
                // An unexpected native error: try again a few times (the engine may have been mid-restart) before this one
                // item is dropped, so one hiccup does not lose a frame or a relay blob.
                if (++failures > 3) return false
                delay(50L * failures)
            }
        }
    }

    private suspend fun handleInbound(e: PrivcordEngine, op: Inbound) {
        when (op) {
            is Inbound.Up -> {
                val mode = networkConfig().transportMode
                val lanOpen = lan?.isOpen(op.peer) == true
                val eligible = when (op.path) {
                    PathKind.DIRECT_LAN -> mode.allowsLan && lanOpen
                    PathKind.BLUETOOTH -> mode.allowsBluetooth && !lanOpen
                    else -> mode.allowsInternet && !lanOpen
                }
                if (eligible) deliver { e.linkUp(op.peer, op.path, op.kind) }
            }
            is Inbound.Down -> if (lan?.isOpen(op.peer) != true &&
                links[op.peer]?.isOpen != true && bleLinks[op.peer]?.isOpen != true
            ) {
                // A transfer cut by the link going down is not coming back as it was: its half-file bubble goes.
                for ((id, f) in incoming.entries.toList()) if (f.sender == op.peer) { incoming.remove(id); progress.remove(id) }
                deliver { e.linkDown(op.peer) }
            }
            is Inbound.Frame -> if (!deliver { e.frameReceived(op.peer, op.text) }) {
                com.duochat.app.engine.Diag.log("link", "incoming frame could not be processed; reconnecting")
                transport.close(op.peer)
                deliver { e.linkDown(op.peer) }
            }
            is Inbound.GameFrame -> {
                // One attempt only, by contract: Busy means NOT delivered. A
                // reliable frame then takes the channels down (they reopen
                // with a resync); an unreliable one is simply dropped.
                try {
                    e.gameBytesReceived(op.peer, op.reliable, op.bytes)
                } catch (cancelled: kotlinx.coroutines.CancellationException) {
                    throw cancelled
                } catch (_: Throwable) {
                    if (op.reliable) closeGameChannels(op.peer)
                }
            }
            // Retried while the engine is busy, like the desktop: a lost report would leave the engine believing a dead
            // game is ready, or never ready (and the close after a dropped reliable frame comes exactly when it is busy).
            is Inbound.GameChannel -> deliver { e.gameChannel(op.peer, op.reliable, op.open) }
            is Inbound.RelayBlob -> deliver { e.signalBlob(op.mailbox, op.blob) }
            is Inbound.PrivateRelayBlob -> if (currentNetworkConfig().transportMode == TransportMode.PRIVATE_NETWORK) {
                deliver { e.privateRelayBlob(op.namespace, op.mailbox, op.blob) }
            }
            Inbound.RefreshBackgroundPolicy -> deliver {
                val plan = com.duochat.app.engine.BackgroundPolicy.plan
                val batterySaver = networkConfig().transportMode == TransportMode.BATTERY_SAVER
                val conserve = batterySaver || com.duochat.app.engine.BackgroundPolicy.idleOnBattery
                e.chatTool("battery_idle", "", conserve.toString())
                e.chatTool("wifi_available", "", transferWifi().toString())
                e.setBackgroundPolicy(plan.internetSync, plan.bulk)
            }
            is Inbound.RefreshDialPolicy -> deliver {
                syncDialPolicy(e)
                if (op.relayChanged && hubStatus() == SignalingStatus.ONLINE) e.resetDialBackoff(null)
            }
            is Inbound.MeshUp -> deliver { e.meshLinkUp(op.link) }
            is Inbound.MeshDown -> deliver { e.meshLinkDown(op.link) }
            is Inbound.MeshFrame -> deliver { e.meshFrame(op.link, op.text) }
        }
    }

    /**
     * Frames the engine sends to one friend go out in order, one at a time, waiting while the data channel's buffer is full
     * (a photo is hundreds of chunks; pushing them all at once would overflow it and end the link).
     */
    private inner class Outbound(val peer: String) {
        // File sends are windowed in the engine, so this comfortably holds normal bursts while keeping a stalled
        // radio from retaining an unbounded number of frames. A full queue rejects the callback and lets the engine retry.
        private val queue = Channel<String>(capacity = 128)
        private val enqueued = java.util.concurrent.atomic.AtomicLong()
        private val written = java.util.concurrent.atomic.AtomicLong()
        /** The file being written out: its id, the count at which it is complete, and how many frames it is. */
        @Volatile private var transfer: Triple<String, Long, Long>? = null
        private var lastShown = -1

        /** The engine has just queued a whole file of [frames] frames: show how far the link has got with it. */
        fun beginTransfer(messageId: String, frames: Long) {
            transfer = Triple(messageId, enqueued.get(), frames.coerceAtLeast(1))
            showProgress()
        }

        private fun showProgress() {
            val (id, end, frames) = transfer ?: return
            val left = (end - written.get()).coerceAtLeast(0)
            val percent = (((frames - left).coerceAtLeast(0)) * 100 / frames).toInt().coerceIn(0, 100)
            if (left == 0L) {
                transfer = null
                lastShown = -1
                progress.remove(id)
            } else if (percent - lastShown >= 2 || lastShown < 0) {
                lastShown = percent
                progress[id] = percent / 100f
            } else return
            _state.update { it.copy(transfers = progress.toMap()) }
        }

        private val job = scope.launch(Dispatchers.Default) {
            for (frame in queue) {
                if (senders[peer] !== this@Outbound) break
                val local = lan?.takeIf { it.isOpen(peer) }
                val web = links[peer]?.takeIf { it.isOpen }
                val ble = if (web == null) bleLinks[peer]?.takeIf { it.isOpen } else null
                val ok = when {
                    local != null -> local.send(peer, frame)
                    web != null -> web.awaitWritable() && senders[peer] === this@Outbound && web.sendJson(frame)
                    ble != null -> ble.sendJson(frame)
                    else -> false
                }
                if (ok) {
                    written.incrementAndGet()
                    if (transfer != null) showProgress()
                }
                if (!ok) {
                    if (!senders.remove(peer, this@Outbound)) break
                    transfer?.let { progress.remove(it.first) }
                    transfer = null
                    // The LAN reader reports its own failure. Old WebRTC or BLE senders can only close their own link.
                    if (local == null && lan?.isOpen(peer) != true) {
                        if (web != null && links.remove(peer, web)) web.close()
                        if (ble != null && bleLinks.remove(peer, ble)) ble.close()
                        if (links[peer]?.isOpen != true && bleLinks[peer]?.isOpen != true) inbound.trySend(Inbound.Down(peer))
                    }
                    break
                }
            }
        }

        // However this sender ends (link dropped, replaced, stopped), a half-sent file leaves no progress bar behind.
        init {
            job.invokeOnCompletion {
                transfer?.let { t ->
                    transfer = null
                    if (progress.remove(t.first) != null) _state.update { it.copy(transfers = progress.toMap()) }
                }
            }
        }

        fun add(frame: String): Boolean = queue.trySend(frame).isSuccess.also { if (it) enqueued.incrementAndGet() }

        fun stop() {
            queue.cancel()
            job.cancel()
        }
    }

    private val senders = ConcurrentHashMap<String, Outbound>()

    private fun stopSender(peer: String) {
        senders.remove(peer)?.stop()
    }

    private val bleEnv = AndroidBleEnvironment(app)
    private val bleLinks = ConcurrentHashMap<String, BleTransport>()
    private val bleLastAttempt = ConcurrentHashMap<String, Long>()
    private var automaticBleSearch: Pair<String, BleTransport>? = null
    private var meshRadio: AndroidMeshRadio? = null
    private var meshRequested = false
    private val links = ConcurrentHashMap<String, WebRtcTransport>()
    private val dialStartedAt = ConcurrentHashMap<String, Long>()
    /**
     * The relay connections: one per relay for every mailbox (our own, plus any the engine asks for: invites, channels).
     * All the logic is the Rust `SignalingClient`; this only runs the WebSockets (see [RelaySockets]).
     */
    private val sockets = RelaySockets(
        scope = scope,
        network = { networkConfig() },
        deliver = { mailbox, blob -> inbound.trySend(Inbound.RelayBlob(mailbox, blob)) },
        changed = {
            inbound.trySend(Inbound.RefreshDialPolicy(relayChanged = true))
            requestRefresh()
        },
        pingSeconds = ::relayPingSeconds,
    )

    private fun relayPingSeconds(quietMs: Long) =
        com.duochat.app.signaling.pingSecondsFor(EngineHost.screenStarted, EngineHost.unmetered, quietMs)

    private fun hubStatus(): SignalingStatus = privateRelay?.status() ?: sockets.status()

    private fun reconfigureRelay() {
        if (privateProfileActive) privateRelay?.reconfigure() else sockets.reconfigure()
    }

    private fun syncDialPolicy(engine: PrivcordEngine) {
        val network = networkConfig()
        val relayOnline = storeForwardAllowed(network) && hubStatus() == SignalingStatus.ONLINE
        engine.chatTool("dial_policy", openChat.orEmpty().takeIf { visible }.orEmpty(), relayOnline.toString())
    }

    /** The account's other devices on the local network (step 7). */
    @Volatile private var lan: AndroidLan? = null

    private val transport = object : TransportCallbacks {
        override fun send(peer: String, frame: String): Boolean {
            val open = links[peer]?.isOpen == true || bleLinks[peer]?.isOpen == true || lan?.isOpen(peer) == true
            if (!open) return false
            return senders.computeIfAbsent(peer) { Outbound(it) }.add(frame)
        }

        override fun sendRaw(link: String, frame: String): Boolean = meshRadio?.send(link, frame) == true

        override fun close(peer: String) {
            stopSender(peer)
            links.remove(peer)?.close()
            bleLinks.remove(peer)?.close()
            lan?.close(peer)
        }

        override fun signalAvailable(): Boolean =
            networkConfig().transportMode.allowsInternet && networkConfig().signaling.isNotEmpty()

        override fun signalSubscribe(mailbox: String): Boolean = sockets.subscribe(mailbox)

        override fun signalUnsubscribe(mailbox: String) {
            sockets.unsubscribe(mailbox)
        }

        override fun signalPut(mailbox: String, blob: String, kind: SignalKind, ttlSec: UInt): Boolean =
            // No relay configured, or every socket failed: say so, and the engine hands the blob to mutual friends instead.
            sockets.put(mailbox, blob, kind == SignalKind.LIVE, ttlSec.toInt())
    }

    /**
     * Linked play (binary game channels): the engine hands sealed game frames
     * here and they go to that peer's WebRTC game channel. The game module
     * sets the listeners below when it mounts; until then frames are dropped
     * (the engine still counts the link ready, so set a listener before
     * opening play).
     */
    @Volatile var onGameBytes: ((peer: String, reliable: Boolean, bytes: ByteArray) -> Unit)? = null
    @Volatile var onGameReady: ((peer: String) -> Unit)? = null
    @Volatile var onGameFailed: ((peer: String, reason: String) -> Unit)? = null
    @Volatile var onGameClosed: ((peer: String) -> Unit)? = null

    private val gameTransport = object : GameTransportCallbacks {
        override fun sendGameBinary(peer: String, reliable: Boolean, bytes: ByteArray): Boolean =
            links[peer]?.sendGame(bytes, reliable) == true
    }

    /**
     * Ask the engine to open linked play with [peer]; null when it refused. When the engine says this side offers
     * (the link and caps are already up, so no `GameRenegotiationRequested` event will come), the offer starts here.
     */
    suspend fun openGame(peer: String): uniffi.privcord_ffi.GameOpenActionDto? {
        val action = io { runCatching { engine?.openGame(peer) }.getOrNull() }
        if (action == uniffi.privcord_ffi.GameOpenActionDto.OFFER_RENEGOTIATION) beginGameRenegotiation(peer)
        return action
    }

    /** Create the game channels on the live connection to [peer] and send the renegotiation offer. */
    private suspend fun beginGameRenegotiation(peer: String) {
        val t = links[peer] ?: return
        if (!t.isOpen) return
        val sdp = runCatching { t.beginGameRenegotiation() }.getOrNull() ?: return
        if (links[peer] === t) signal(peer, SignalKindDto.RENEGOTIATE_OFFER, sdp)
    }

    fun closeGame(peer: String) {
        scope.launch { io { runCatching { engine?.closeGame(peer) } } }
    }

    /** Send one plaintext game frame for the engine to seal. False when not taken. */
    fun sendGame(peer: String, reliable: Boolean, bytes: ByteArray): Boolean {
        val e = engine ?: return false
        return runCatching { e.sendGame(peer, reliable, bytes) }.isSuccess
    }

    /**
     * Take the game channels down after a reliable frame could not be delivered
     * (the engine's queue was full): on reopen the engine resyncs instead of
     * failing the next game.
     */
    private fun closeGameChannels(peer: String) {
        links[peer]?.closeGameChannels()
        inbound.trySend(Inbound.GameChannel(peer, true, false))
        inbound.trySend(Inbound.GameChannel(peer, false, false))
    }

    private val notifier = object : NotifierCallbacks {
        override fun messageReceived(conversation: String, sender: String, preview: String, silent: Boolean) {
            scope.launch {
                if (stopped || privateProfileActive || visible && openChat == conversation) return@launch
                // With the screen closed [last] is not refreshed: a chat added since then is looked up, not titled "New message".
                val known = last?.takeIf { s ->
                    s.ownUid == conversation || s.contacts.any { it.uid == conversation } || s.groups.any { it.id == conversation }
                }
                val snapshot = known ?: engine?.takeUnless { conversation.startsWith("chan:") }
                    ?.let { e -> io { runCatching { e.snapshotRecent(0u) }.getOrNull() } } ?: last
                if (stopped) return@launch
                val title = snapshot?.contacts?.firstOrNull { it.uid == conversation }?.displayName
                    ?: snapshot?.groups?.firstOrNull { it.id == conversation }?.name
                    ?: if (conversation.startsWith("chan:")) "#${conversation.removePrefix("chan:")}" else "New message"
                val senderName = snapshot?.contacts?.firstOrNull { it.uid == sender }?.displayName ?: title
                onNotify(IncomingNotice("", conversation, title, preview, silent = silent, sender = senderName, senderId = sender))
                notified[conversation] = android.os.SystemClock.elapsedRealtime()
                rememberShown(conversation)
            }
        }
    }

    /**
     * The newest messages from others in each chat whose notification this engine posted (what that notification may show).
     * Most such chats are not open, so their messages are not in the screen's state: a message there deleted for everyone,
     * or removed on a linked device, is found here instead and its notification goes.
     */
    private val shownIds = ConcurrentHashMap<String, Set<String>>()

    private suspend fun rememberShown(conversation: String) {
        val e = engine ?: return
        val own = last?.ownUid
        val page = io { runCatching { e.messagesBefore(conversation, null, SHOWN_MESSAGES.toUInt()) }.getOrNull() } ?: return
        val ids = page.messages.filter { it.sender != own }.map { it.id }.toSet()
        shownIds.merge(conversation, ids) { was, now -> if (was.size >= 4 * SHOWN_MESSAGES) now else was + now }
    }

    /** [messageId] changed ([removed]: is gone): if a notification may show it and it is deleted, the notification goes. */
    private suspend fun clearShown(messageId: String, removed: Boolean) {
        val conversation = shownIds.entries.firstOrNull { messageId in it.value }?.key ?: return
        if (!removed) {
            // A reaction changes a message too: only a deletion takes the notification.
            val e = engine ?: return
            val page = io { runCatching { e.messagesBefore(conversation, null, 50u) }.getOrNull() } ?: return
            if (page.messages.none { it.id == messageId && it.deleted }) return
        }
        shownIds.remove(conversation)
        notified.remove(conversation)
        com.duochat.app.notifications.DuoNotifications.clear(app, conversation)
    }

    /**
     * When this engine last posted each chat's notification (and each friend request's, keyed `request-<uid>`). A chat read on
     * a linked device, or a request settled anywhere, takes its notification out of the shade at the next look.
     */
    private val notified = ConcurrentHashMap<String, Long>()

    /** [readAt]: when [s] began to be read, so a notification posted after that is not taken by a snapshot without it. */
    private fun clearSettledNotifications(s: SnapshotDto, readAt: Long) {
        for ((id, at) in notified.entries.toList()) {
            if (at >= readAt) continue
            val settled = if (id.startsWith("request-")) {
                s.requests.none { "request-${it.uid}" == id }
            } else {
                (s.conversations.firstOrNull { it.id == id }?.unread?.toInt() ?: 0) == 0
            }
            if (!settled || !notified.remove(id, at)) continue
            if (id.startsWith("request-")) com.duochat.app.notifications.DuoNotifications.clearEvent(app, id)
            else { shownIds.remove(id); com.duochat.app.notifications.DuoNotifications.clear(app, id) }
        }
    }

    // ------------------------------------------------------------------ lifecycle

    override suspend fun start() {
        var unclaimedEngine: PrivcordEngine? = null
        try {
            val profile = loadPrivateProfile()
            coroutineContext.ensureActive()
            check((profile != null) == (currentNetworkConfig().transportMode == TransportMode.PRIVATE_NETWORK)) {
                "The network profile changed during startup. Try again."
            }
            privateProfileActive = profile != null
            publicProfileReady = !privateProfileActive
            val relay = profile?.let {
                PrivateRelayTransport(
                    connection = PrivateRelayCredentials(app, it.namespace).connection(it.bootstrap, it.networkId),
                    scope = scope,
                    network = {
                        val current = currentNetworkConfig()
                        if (privateRelayReady) current else current.copy(transportMode = TransportMode.OFFLINE_ONLY)
                    },
                    deliver = { namespace, mailbox, blob -> inbound.trySend(Inbound.PrivateRelayBlob(namespace, mailbox, blob)) },
                    changed = {
                        inbound.trySend(Inbound.RefreshDialPolicy(relayChanged = true))
                        requestRefresh()
                    },
                    pingSeconds = ::relayPingSeconds,
                ).also { adapter ->
                    privateRelay = adapter
                    adapter.networkChanged(EngineHost.online)
                }
            }
            val started = withContext(Dispatchers.IO) {
                val native = if (profile == null) {
                    PrivcordEngine.start(File(app.noBackupFilesDir, "privcord.db").path, conversationId, secure, transport, notifier)
                } else {
                    profile.openEngine(app.noBackupFilesDir.path, PrivateProfileKeystore(app, profile.namespace), checkNotNull(relay), notifier)
                }
                native.also { unclaimedEngine = it }
            }
            engine = started
            unclaimedEngine = null
            privateRelayReady = profile?.enrollment != null
            applyMeshPolicy()
            if (!privateProfileActive) runCatching { started.setGameTransport(gameTransport) }
            // The diagnostic log: screens and the platform write to it through here; it is on unless the person turned it off.
            runCatching {
                com.duochat.app.engine.Diag.on = org.json.JSONObject(started.diagStatusJson()).optBoolean("enabled", true)
            }
            com.duochat.app.engine.Diag.attach { category, event, detail -> started.diagLog(category, event, detail) }
            com.duochat.app.engine.Diag.log("app", "engine started", "")
            applyOwnName()
            if (!privateProfileActive) {
                migrateLegacyMutes(started)
                sendZone(started)
            }
            loadPrefs(started)
            val active = openChat
            val snapshot = readChatWindow(started, active)
            last = snapshot
            if (snapshot.ownUid == null) {
                _state.update { it.copy(phase = EnginePhase.NEEDS_IDENTITY) }
            } else {
                _state.update { it.copy(phase = EnginePhase.READY, uid = snapshot.ownUid!!) }
                publish(snapshot, active)
            }
            startPump(started)
            watchTor()
            inboundJob = scope.launch(Dispatchers.IO) { for (op in inbound) handleInbound(started, op) }
            refreshJob = scope.launch {
                for (signal in refreshRequests) {
                    delay(60) // coalesce bursts
                    refreshNow()
                }
            }
            runCatching { withContext(Dispatchers.IO) { started.setGroupOnly(groupOnly) } }
            coroutineContext.ensureActive()
            com.duochat.app.engine.BackgroundPolicy.addListener(backgroundPolicyChanged)
            backgroundPolicyChanged()
            // The account's other devices on this network: found and linked directly, even with no internet.
            lan = if (privateProfileActive) null else AndroidLan(
                app, scope,
                beacon = { port -> runCatching { started.lanBeacon(port.toUShort()) }.getOrNull() },
                discover = {
                    lanAvailable() && !networkConfig().torMode &&
                        networkConfig().transportMode.allowsLan
                },
                onScreen = { EngineHost.screenStarted },
                expectedPeers = { expectedLanPeers(last) },
                seen = { b -> runCatching { started.lanBeaconSeen(b) }.getOrNull() },
                onUp = { peer ->
                    stopSender(peer)
                    links.remove(peer)?.close()
                    bleLinks.remove(peer)?.close()
                    inbound.trySend(Inbound.Up(peer, PathKind.DIRECT_LAN, LinkKind.OPEN))
                },
                onFrame = { peer, text -> inbound.trySend(Inbound.Frame(peer, text)) },
                onDown = { peer -> inbound.trySend(Inbound.Down(peer)) },
            )
            lan?.start()
            runCatching {
                withContext(Dispatchers.IO) {
                    val network = networkConfig()
                    started.setStoreForward(storeForwardAllowed(network))
                }
            }
            relay?.reconfigure()
            requestRefresh()
        } catch (error: Throwable) {
            publicProfileReady = false
            privateRelayReady = false
            applyMeshPolicy()
            sockets.stop()
            privateRelay?.close()
            if (!stopped) _state.update { it.copy(phase = EnginePhase.ERROR, error = error.message ?: "Startup failed.") }
        } finally {
            unclaimedEngine?.let { abandoned ->
                withContext(NonCancellable + Dispatchers.IO) {
                    runCatching { abandoned.shutdown() }
                    runCatching { abandoned.close() }
                }
            }
        }
    }

    /** First run: derive the identity from the recovery phrase in the engine (the Keystore keeps its keys). */
    override suspend fun recoverIdentity(phrase: String, passphrase: String): Result<Unit> = runCatching {
        // The engine starts in the background; wait for it (a few seconds at most).
        var waited = 0
        while (engine == null && waited < 100) { delay(100); waited += 1 }
        val e = engine ?: throw IllegalStateException("The engine is not ready yet.")
        try {
            withContext(Dispatchers.IO) { e.recoverIdentity(phrase, passphrase) }
        } catch (t: uniffi.privcord_ffi.FfiException) {
            throw IllegalStateException(friendly(t))
        }
    }

    override fun stop() {
        if (stopped) return
        stopped = true
        publicProfileReady = false
        privateRelayReady = false
        cancelManual()
        com.duochat.app.engine.Diag.log("app", "engine stopping", "")
        com.duochat.app.engine.Diag.detach()
        com.duochat.app.engine.BackgroundPolicy.removeListener(backgroundPolicyChanged)
        lan?.stop()
        lan = null
        refreshJob?.cancel()
        refreshRequests.close()
        inbound.close()
        for (peer in senders.keys.toList()) stopSender(peer)
        for (t in links.values) runCatching { t.close() }
        links.clear()
        for (t in bleLinks.values) runCatching { t.close() }
        bleLinks.clear()
        runCatching { meshRadio?.stop() }
        meshRadio = null
        privateRelay?.close()
        sockets.stop()
        val e = engine
        engine = null
        closer = Thread {
            runCatching { e?.shutdown() }
            runCatching { e?.close() }
        }.also { it.start() }
        _state.update { it.copy(phase = EnginePhase.STOPPED) }
    }

    override suspend fun awaitStopped() = withContext(Dispatchers.IO) {
        closer?.join()
        Unit
    }

    /** Whether Orbot answers, checked every few seconds while Tor mode is on (for the chat's explanation). */
    @Volatile private var torRunning = false
    private val torPolicyChanged = Channel<Unit>(Channel.CONFLATED)

    private fun watchTor() {
        scope.launch(Dispatchers.IO) {
            var was: Boolean? = null
            while (!stopped) {
                if (networkConfig().torMode) {
                    torRunning = com.duochat.app.signaling.torIsRunning()
                    if (torRunning != was) {
                        was = torRunning
                        // Orbot just started: open the sockets now instead of waiting for their retry.
                        if (torRunning) reconfigureRelay()
                        requestRefresh()
                    }
                } else {
                    was = null
                    torRunning = false
                    torPolicyChanged.receive()
                    continue
                }
                withTimeoutOrNull(if (EngineHost.screenStarted) 5_000L else 15_000L) {
                    torPolicyChanged.receive()
                }
            }
        }
    }

    private fun startPump(e: PrivcordEngine) {
        pump = Thread {
            while (!stopped) {
                val started = System.nanoTime()
                val event = try { e.nextEvent(30_000u) } catch (_: Exception) { null }
                if (stopped) break
                if (event == null) {
                    // A disconnected native queue returns null immediately. Avoid spinning, but
                    // resume polling immediately after a normal 30-second timeout.
                    if (System.nanoTime() - started < 500_000_000L) {
                        try { Thread.sleep(500) } catch (_: InterruptedException) { break }
                    }
                    continue
                }
                scope.launch { onEvent(event) }
            }
        }.apply { isDaemon = true; name = "rust-engine-events"; start() }
    }

    private fun requestRefresh() {
        if (EngineHost.screenStarted) refreshRequests.trySend(Unit)
    }

    /** The engine keeps quiet in quiet hours in the person's own time, so it needs the zone (and its daylight saving). */
    private fun sendZone(e: PrivcordEngine) {
        val minutes = java.util.TimeZone.getDefault().getOffset(System.currentTimeMillis()) / 60_000
        if (minutes != zoneSent) {
            runCatching { e.setUtcOffsetMinutes(minutes) }.onSuccess { zoneSent = minutes }
        }
    }

    private fun loadPrefs(e: PrivcordEngine) {
        runCatching { prefs = com.duochat.app.data.parsePrefs(e.prefsJson()) }
        runCatching { meshHops = com.duochat.app.data.parseMeshHops(e.meshHopsJson()) }
    }

    private suspend fun migrateLegacyMutes(e: PrivcordEngine) {
        val old = legacyMuted()
        if (old.isEmpty()) return
        withContext(Dispatchers.IO) { old.forEach { runCatching { e.setMuteUntil(it, com.duochat.app.data.MUTE_FOREVER) } } }
        clearLegacyMuted()
    }

    private suspend fun refreshNow() {
        if (!EngineHost.screenStarted) return
        val e = engine ?: return
        withContext(Dispatchers.IO) {
            if (!privateProfileActive) sendZone(e)
            loadPrefs(e)
        }
        val active = openChat
        val readAt = android.os.SystemClock.elapsedRealtime()
        val snapshot = runCatching { readChatWindow(e, active) }
            // A snapshot that cannot be read leaves the screen as it was: say so in the diagnostics instead of nowhere.
            .onFailure { com.duochat.app.engine.Diag.log("engine", "snapshot failed", it.message.orEmpty().take(120)) }
            .getOrNull() ?: return
        if (visible && active != null && active == openChat) {
            val before = last?.conversations?.firstOrNull { it.id == active }?.unread ?: 0u
            val after = snapshot.conversations.firstOrNull { it.id == active }?.unread ?: 0u
            // Linked-device history can arrive without a live MessageAdded event.
            if (after > before) markOpen(active)
        }
        val rosterChanged = expectedLanPeers(last) != expectedLanPeers(snapshot)
        last = snapshot
        clearSettledNotifications(snapshot, readAt)
        if (rosterChanged) lan?.refreshPolicy()
        if (snapshot.ownUid != null) {
            _state.update { it.copy(phase = EnginePhase.READY, uid = snapshot.ownUid!!) }
            publish(snapshot, active)
        }
    }

    // ------------------------------------------------------------------ events from the engine

    private suspend fun onEvent(event: EventDto) {
        when (event) {
            EventDto.DraftsChanged -> _state.update { it.copy(draftRevision = it.draftRevision + 1) }
            is EventDto.Lagged -> {
                // Missed events may include a sent file's closing 100%: its ring would spin forever. Arriving files expire
                // on their own; a transfer still moving shows again with its next progress event.
                progress.keys.retainAll(incoming.keys)
                _state.update { it.copy(draftRevision = it.draftRevision + 1, transfers = progress.toMap()) }
                requestRefresh()
            }
            is EventDto.DialRequested -> {
                android.util.Log.i("RustEngine", "dial initiator=${event.initiator} signaling=${hubStatus()}")
                com.duochat.app.engine.Diag.log("link", "dial requested", if (event.initiator) "offer side" else "answer side")
                initiatorOf[event.peer] = event.initiator
                dial(event.peer, event.initiator)
            }
            is EventDto.SignalReceived -> {
                android.util.Log.i("RustEngine", "signal ${event.kind}")
                com.duochat.app.engine.Diag.log("link", "signaling message received", event.kind.name.lowercase())
                onSignal(event.peer, event.kind, event.sdp)
            }
            is EventDto.MessageAdded -> requestRefresh()
            is EventDto.InviteFound -> { lookup?.complete(true); requestRefresh() }
            is EventDto.InviteLookupFailed -> { lookup?.complete(false); requestRefresh() }
            // Someone used our six words or scanned our QR code: they wait as a request, accepted with one tap. Say so
            // even when the app is in the background (the request screen opens with the app).
            is EventDto.InviteRequest -> {
                val e = engine
                val name = e?.let { runCatching { withContext(Dispatchers.IO) { it.snapshotRecent(0u) } }.getOrNull() }
                    ?.requests?.firstOrNull { it.uid == event.uid }?.name ?: "Someone"
                if (!privateProfileActive) onNotify(IncomingNotice("request-${event.uid}", "", "$name wants to add you", "Open PrivCord to accept.", isMessage = false))
                notified["request-${event.uid}"] = android.os.SystemClock.elapsedRealtime()
                requestRefresh()
            }
            is EventDto.FileProgress -> {
                val fraction = event.percent.toInt() / 100f
                incoming[event.messageId]?.seen = System.currentTimeMillis()
                val changed = if (event.percent >= 100u) progress.remove(event.messageId) != null
                    else progress.put(event.messageId, fraction) != fraction
                if (changed) _state.update { it.copy(transfers = progress.toMap()) }
                // The last chunk is the file arriving whole (it is in the snapshot now); a refused one has no message at all.
                if (event.percent >= 100u) { incoming.remove(event.messageId); requestRefresh() }
            }
            is EventDto.FileIncoming -> {
                incoming[event.messageId] = Incoming(event.conversation, event.sender, event.name, event.size.toLong())
                progress.putIfAbsent(event.messageId, 0f)
                _state.update { it.copy(transfers = progress.toMap()) }
                requestRefresh()
            }
            is EventDto.StorageTrouble -> say("This phone could not save something. Check that it has free storage, or your chats and settings may not be kept.")
            is EventDto.ScheduledDropped -> say("A scheduled message (\"${event.preview}\") was not sent: the friend or group it was for is no longer here.")
            is EventDto.FileTurnedAway -> say("A file from a friend (${event.name}) was turned away: this phone has no room for it. Free some space (delete old files) and ask your friend to send it again.")
            is EventDto.FileQueued -> senders[event.peer]?.beginTransfer(event.messageId, event.frames.toLong())
            is EventDto.PeerStateChanged -> requestRefresh()
            is EventDto.ContactRemoved -> { forgetPeerState(event.uid); com.duochat.app.notifications.DuoNotifications.clear(app, event.uid); requestRefresh() }
            // A removed message (deleted here or on a linked device) must not stay readable in its chat's notification.
            is EventDto.MessageRemoved -> {
                _state.value.messages.entries.firstOrNull { (_, list) -> list.any { it.messageId == event.messageId } }
                    ?.key?.let { com.duochat.app.notifications.DuoNotifications.clear(app, it) }
                clearShown(event.messageId, removed = true)
                requestRefresh()
            }
            is EventDto.MessageChanged -> {
                clearShown(event.messageId, removed = false)
                requestRefresh()
            }
            is EventDto.DeviceLink -> {
                if (event.stage == "done") lan?.refreshPolicy()
                _state.update { it.copy(deviceLink = com.duochat.app.data.DeviceLinkState(event.stage, event.code, event.name)) }
                requestRefresh()
            }
            is EventDto.GameRenegotiationRequested -> beginGameRenegotiation(event.peer)
            is EventDto.GameBytes -> onGameBytes?.invoke(event.peer, event.reliable, event.bytes)
            is EventDto.GameReady -> onGameReady?.invoke(event.peer)
            is EventDto.GameFailed -> {
                // The engine is done with this game: drop the channels too, or a later open would find them still
                // there, see no "open" event for them, and time out.
                links[event.peer]?.closeGameChannels()
                onGameFailed?.invoke(event.peer, event.reason)
            }
            is EventDto.GameClosed -> {
                links[event.peer]?.closeGameChannels()
                onGameClosed?.invoke(event.peer)
            }
            is EventDto.GameCaps -> Unit
            else -> requestRefresh()
        }
    }

    // ------------------------------------------------------------------ WebRTC links (platform adapter)

    /**
     * Who sends the offer on a link is the engine's decision (it knows which of our addresses this link is on, so a device
     * of the same account gets it right). The adapter keeps the engine's last answer for each friend and uses it; only
     * before the engine has said anything does it fall back to comparing ids.
     */
    private val initiatorOf = java.util.concurrent.ConcurrentHashMap<String, Boolean>()

    /** A friend was removed: nothing this adapter noted about them (or their devices) may colour a later friendship. */
    private fun forgetPeerState(uid: String) {
        fun <V> MutableMap<String, V>.forget() = keys.removeAll { it == uid || it.startsWith("$uid.") }
        initiatorOf.forget(); attempts.forget(); heardFrom.forget(); progress.forget(); incoming.forget()
        bleLastAttempt.forget(); dialStartedAt.forget()
        if (openChat == uid) earlierLimit = 0
    }

    private fun isInitiator(peer: String): Boolean = initiatorOf[peer] ?: ((last?.ownUid ?: "") < peer)

    private suspend fun dial(peer: String, initiator: Boolean) {
        if (lan?.isOpen(peer) == true) return
        val mode = networkConfig().transportMode
        if (mode.allowsBluetooth) tryBluetooth(peer)
        if (!mode.allowsInternet) return
        // Tor mode: never a direct connection (it would show this phone's address); messages go through the relays.
        if (networkConfig().torMode) return
        if (hubStatus() != SignalingStatus.ONLINE) return
        val now = android.os.SystemClock.elapsedRealtime()
        val existing = links[peer]
        if (existing?.isOpen == true || bleLinks[peer]?.isOpen == true) return
        if (existing != null && now - (dialStartedAt[peer] ?: 0L) < OFFER_TIMEOUT_MS) return
        dialStartedAt[peer] = now
        attempts.merge(peer, 1, Int::plus)
        if (initiator) {
            offer(peer)
        } else {
            // The other side offers; tell them we are here.
            signal(peer, SignalKindDto.READY, null)
        }
    }

    private fun newTransport(peer: String): WebRtcTransport {
        check(networkConfig().transportMode.allowsInternet) {
            "WebRTC is disabled by the current connection mode."
        }
        check(!networkConfig().torMode) { "WebRTC is disabled in Tor mode." }
        stopSender(peer)
        // Closing the old link reports its closing a moment later, after this new one is already in place: that report says
        // nothing about the new link and must not take it down (the engine saw "link up" and at once "link down", and a
        // message sent right then waited for a reset by hand).
        val mine = arrayOfNulls<WebRtcTransport>(1)
        val previous = links.remove(peer)
        val wasOpen = previous?.isOpen == true
        previous?.close()
        if (wasOpen && lan?.isOpen(peer) != true && bleLinks[peer]?.isOpen != true) {
            // An incoming fresh offer can replace an open channel. Report the real gap even
            // though its obsolete onClose callback is deliberately ignored.
            inbound.trySend(Inbound.Down(peer))
        }
        val created = WebRtcTransport(
            app, networkConfig().iceServers(), networkConfig().forceRelay,
            object : WebRtcTransport.Handlers {
                override fun onOpen() {
                    val active = mine[0] ?: return
                    if (links[peer] !== active) return
                    if (lan?.isOpen(peer) == true || bleLinks[peer]?.isOpen == true ||
                        !networkConfig().transportMode.allowsInternet
                    ) {
                        if (links.remove(peer, active)) active.close()
                        return
                    }
                    com.duochat.app.engine.Diag.log("link", "secure data channel open")
                    // Open the link in the engine at once; how it is routed (direct, relayed) is found out in the background and
                    // corrected afterwards, so connecting never waits for the statistics.
                    inbound.trySend(Inbound.Up(peer, PathKind.UNKNOWN, LinkKind.ENCRYPTED))
                    scope.launch {
                        val current = active
                        for (wait in longArrayOf(0L, 1_500L)) {
                            delay(wait)
                            val path = runCatching { current.connectionPath() }.getOrNull()
                            if (path != null) {
                                io {
                                    if (links[peer] === current && lan?.isOpen(peer) != true) {
                                        runCatching { engine?.setLinkPath(peer, path.toKind()) }
                                    }
                                }
                                break
                            }
                        }
                        requestRefresh()
                    }
                }

                override fun onClose() {
                    val current = mine[0] ?: return
                    if (!links.remove(peer, current)) return
                    current.close()
                    if (lan?.isOpen(peer) == true || bleLinks[peer]?.isOpen == true) return
                    com.duochat.app.engine.Diag.log("link", "connection closed")
                    stopSender(peer)
                    inbound.trySend(Inbound.Down(peer))
                    scope.launch { requestRefresh() }
                }

                override fun onFrame(data: String) {
                    if (links[peer] === mine[0] && lan?.isOpen(peer) != true) inbound.trySend(Inbound.Frame(peer, data))
                }

                override fun onGameFrame(reliable: Boolean, data: ByteArray) {
                    if (links[peer] === mine[0] && lan?.isOpen(peer) != true) {
                        inbound.trySend(Inbound.GameFrame(peer, reliable, data))
                    }
                }

                override fun onGameChannelOpen(reliable: Boolean) {
                    if (links[peer] === mine[0]) inbound.trySend(Inbound.GameChannel(peer, reliable, true))
                }

                override fun onGameChannelClosed(reliable: Boolean) {
                    if (links[peer] === mine[0]) inbound.trySend(Inbound.GameChannel(peer, reliable, false))
                }

                override fun onError(message: String) {
                    com.duochat.app.engine.Diag.log("link", "WebRTC transport error")
                    scope.launch { requestRefresh() }
                }
            },
        )
        mine[0] = created
        links[peer] = created
        return created
    }

    private fun discardAttempt(peer: String, transport: WebRtcTransport) {
        if (links.remove(peer, transport)) {
            dialStartedAt.remove(peer)
            transport.close()
        }
    }

    private suspend fun offer(peer: String) {
        val t = runCatching { newTransport(peer) }.getOrNull() ?: return
        val sdp = runCatching { t.createOffer() }.onFailure {
            discardAttempt(peer, t)
            com.duochat.app.engine.Diag.log("link", "offer creation failed")
        }.getOrNull() ?: return
        if (links[peer] !== t) return
        if (!signal(peer, SignalKindDto.OFFER, sdp)) {
            // Nothing carried it: drop this half-made connection, so the engine's next try is not held back by it.
            discardAttempt(peer, t)
        }
    }

    /**
     * Connection setup for [peer], through whatever can carry it (a relay, or a friend in the middle). False when nothing
     * can right now (no relay, no route: the engine answers NoRoute) or the engine is busy; it dials again on its own
     * schedule, so this is not an error.
     */
    private suspend fun signal(peer: String, kind: SignalKindDto, sdp: String?): Boolean = io {
        if (!networkConfig().transportMode.allowsInternet) return@io false
        val e = engine ?: return@io false
        runCatching { e.sendSignal(peer, kind, sdp) }
            .onFailure {
                android.util.Log.w("RustEngine", "signal ${kind.name.lowercase()} not sent: ${it.javaClass.simpleName}")
                com.duochat.app.engine.Diag.log("link", "signaling message could not be sent", kind.name.lowercase())
            }
            .isSuccess
    }

    private suspend fun onSignal(peer: String, kind: SignalKindDto, sdp: String?) {
        if (!networkConfig().transportMode.allowsInternet) return
        if (lan?.isOpen(peer) == true || bleLinks[peer]?.isOpen == true) return
        heardFrom[peer] = true
        when (kind) {
            SignalKindDto.READY -> {
                // They are online right now: forget the retry delay for this friend and offer without waiting.
                if (links[peer]?.isOpen == true || bleLinks[peer]?.isOpen == true) return
                io { runCatching { engine?.resetDialBackoff(peer) } }
                val ex = links[peer]
                val busy = ex != null && !ex.isOpen && android.os.SystemClock.elapsedRealtime() - (dialStartedAt[peer] ?: 0L) < OFFER_TIMEOUT_MS
                if (isInitiator(peer) && !busy) {
                    dialStartedAt[peer] = android.os.SystemClock.elapsedRealtime()
                    offer(peer)
                }
            }
            SignalKindDto.OFFER -> {
                if (sdp == null) return
                // Private mode (Tor): never answer. The answer carries this phone's addresses to the other side.
                if (networkConfig().torMode) return
                val existing = links[peer]
                if (existing != null && existing.incomingOffer == sdp) {
                    if (!existing.isOpen) existing.localAnswer?.let { signal(peer, SignalKindDto.ANSWER, it) }
                    return
                }
                val t = runCatching { newTransport(peer) }.getOrNull() ?: return
                dialStartedAt[peer] = android.os.SystemClock.elapsedRealtime()
                val answer = runCatching { t.acceptOffer(sdp) }.onFailure {
                    discardAttempt(peer, t)
                }.getOrNull() ?: return
                if (links[peer] === t && !signal(peer, SignalKindDto.ANSWER, answer)) {
                    discardAttempt(peer, t)
                }
            }
            SignalKindDto.ANSWER -> {
                if (sdp == null) return
                val t = links[peer] ?: return
                if (t.isOpen || t.incomingOffer != null) return
                if (runCatching { t.applyAnswer(sdp) }.getOrDefault(false) && links[peer] === t) {
                    // Preserve enough time for ICE checks even when the answer took most of the dial window.
                    val now = android.os.SystemClock.elapsedRealtime()
                    dialStartedAt[peer] = maxOf(dialStartedAt[peer] ?: now, now - OFFER_TIMEOUT_MS + 12_000L)
                }
            }
            SignalKindDto.RENEGOTIATE_OFFER -> {
                // Linked play: add the game channels to the live connection (no new link).
                if (sdp == null || networkConfig().torMode) return
                val t = links[peer] ?: return
                if (!t.isOpen) return
                val answer = runCatching { t.acceptGameRenegotiation(sdp) }.getOrNull() ?: return
                if (links[peer] === t) signal(peer, SignalKindDto.RENEGOTIATE_ANSWER, answer)
            }
            SignalKindDto.RENEGOTIATE_ANSWER -> {
                if (sdp == null) return
                val t = links[peer] ?: return
                if (!t.isOpen) return
                runCatching { t.applyGameAnswer(sdp) }
            }
        }
    }

    // ------------------------------------------------------------------ Bluetooth (platform adapter)

    /** Automatic attempts: one friend at a time, never more than once a minute per friend, only when already allowed. */
    private fun tryBluetooth(peer: String) {
        if (!allowsBluetoothAttempt(networkConfig(), manual = false) || bleLinks.isNotEmpty()) return
        if (!EngineHost.screenStarted && networkConfig().transportMode.allowsInternet) return
        if (bleEnv.availability() != BleAvailability.READY) return
        val now = System.currentTimeMillis()
        if (now - (bleLastAttempt[peer] ?: 0L) < BLE_RETRY_MS) return
        bleLastAttempt[peer] = now
        scope.launch { connectBluetooth(peer, manual = false) }
    }

    private fun allowsBluetoothAttempt(network: NetworkConfig, manual: Boolean): Boolean =
        network.transportMode.allowsBluetooth &&
            (manual || (network.bluetooth && network.transportMode.allowsPassiveBluetooth))

    override suspend fun connectBluetooth(uid: String, manual: Boolean): Result<Unit> {
        val failure = { message: String -> Result.failure<Unit>(IllegalStateException(message)) }
        val network = networkConfig()
        if (!allowsBluetoothAttempt(network, manual)) {
            return failure("Bluetooth is disabled by the current connection settings.")
        }
        val own = last?.ownUid ?: return failure("Identity is not ready yet.")
        // `uid` may name one of a friend's devices ("uid.device"), or another device of ours: the person is the part
        // before the dot.
        val person = uid.substringBefore('.')
        val ownDevice = person == own && uid.contains('.')
        if (!ownDevice && last?.contacts?.none { it.uid == person } != false) return failure("Add your friend first.")
        if (lan?.isOpen(uid) == true || bleLinks[uid]?.isOpen == true || links[uid]?.isOpen == true) return Result.success(Unit)
        if (bleLinks.isNotEmpty() && !bleLinks.containsKey(uid)) return failure("Bluetooth is already in use for another friend.")
        when (bleEnv.availability()) {
            BleAvailability.UNSUPPORTED -> return failure("This phone has no Bluetooth LE.")
            BleAvailability.NEEDS_PERMISSION -> return failure("Allow nearby devices to connect over Bluetooth.")
            BleAvailability.ADAPTER_OFF -> return failure("Bluetooth is off. Turn it on, then try again.")
            BleAvailability.READY -> Unit
        }
        if (!bluetoothAttemptBusy.compareAndSet(false, true)) {
            return failure("Already searching over Bluetooth. Wait for that search to finish.")
        }
        return try {
            val currentNetwork = networkConfig()
            if (!allowsBluetoothAttempt(currentNetwork, manual)) {
                return failure("Bluetooth is disabled by the current connection settings.")
            }
            if (bleLinks.isNotEmpty() && !bleLinks.containsKey(uid)) {
                return failure("Bluetooth is already in use for another friend.")
            }
            val secret = call { bleSecret(uid) }.getOrElse { return failure("Bluetooth could not start.") }
            bleLinks.remove(uid)?.close()
            lateinit var created: BleTransport
            created = BleTransport(
                app, { secret },
                // Both phones must choose opposite roles, including when dialing a device address.
                initiatorOf[uid] ?: (own < uid),
                object : BleTransport.Handlers {
                    private var opened = false

                    override fun onOpen() {
                        if (bleLinks[uid] !== created) return
                        if (lan?.isOpen(uid) == true || links[uid]?.isOpen == true ||
                            !allowsBluetoothAttempt(networkConfig(), manual)
                        ) {
                            if (bleLinks.remove(uid, created)) created.close()
                            return
                        }
                        links.remove(uid)?.close()
                        opened = true
                        scope.launch { if (automaticBleSearch?.second === created) automaticBleSearch = null }
                        inbound.trySend(Inbound.Up(uid, PathKind.BLUETOOTH, LinkKind.LAYERED))
                        scope.launch { requestRefresh() }
                    }

                    override fun onClose() {
                        if (!bleLinks.remove(uid, created)) return
                        created.close()
                        if (opened && links[uid]?.isOpen != true && lan?.isOpen(uid) != true) {
                            stopSender(uid)
                            inbound.trySend(Inbound.Down(uid))
                        }
                        scope.launch { requestRefresh() }
                    }

                    override fun onFrame(data: String) {
                        if (bleLinks[uid] === created && lan?.isOpen(uid) != true) inbound.trySend(Inbound.Frame(uid, data))
                    }

                    override fun onError(message: String) {
                        if (manual && bleLinks[uid] === created) say(message)
                    }
                },
            )
            bleLinks[uid] = created
            if (!manual) automaticBleSearch = uid to created
            if (!allowsBluetoothAttempt(networkConfig(), manual)) {
                if (!manual) cancelAutomaticBluetoothSearch()
                else if (bleLinks.remove(uid, created)) created.close()
                return failure("Bluetooth is disabled by the current connection settings.")
            }
            created.start()
            scope.launch {
                delay(if (manual) BLE_MANUAL_SEARCH_MS else BLE_SEARCH_MS)
                if (!created.isOpen && bleLinks.remove(uid, created)) {
                    created.close()
                    if (manual) say(
                        "Could not connect nearby. Bring the devices closer and ask your friend to tap Connect via Bluetooth in this chat.",
                    )
                    requestRefresh()
                }
            }
            requestRefresh()
            Result.success(Unit)
        } catch (error: Exception) {
            bleLinks.remove(uid)?.close()
            failure("Bluetooth could not start: ${error.message ?: error.javaClass.simpleName}")
        } finally {
            bluetoothAttemptBusy.set(false)
        }
    }

    override fun refreshBluetooth() {
        meshRadio?.refresh()
        val open = bleLinks.values.any { it.isOpen }
        val status = bluetoothStatusFor(
            enabledInSettings = open || bleLinks.isNotEmpty() || networkConfig().bluetooth,
            hasEnvironment = true,
            linkIsBluetooth = bleLinks.isNotEmpty(),
            linkReady = open,
            availability = bleEnv.availability(),
            paired = (last?.contacts?.isNotEmpty() == true),
        )
        if (_state.value.bluetooth != status) _state.update { it.copy(bluetooth = status) }
    }

    override fun setMeshEnabled(on: Boolean) {
        meshRequested = on
        applyMeshPolicy()
    }

    private fun applyMeshPolicy() {
        val on = meshRequested && networkConfig().transportMode.allowsPassiveBluetooth
        if (on && meshRadio == null) {
            val radio = AndroidMeshRadio(app)
            meshRadio = radio
            radio.start(object : MeshRadio.Listener {
                override fun onLinkUp(link: String) {
                    inbound.trySend(Inbound.MeshUp(link))
                    scope.launch { requestRefresh() }
                }

                override fun onLinkDown(link: String) {
                    inbound.trySend(Inbound.MeshDown(link))
                    scope.launch { requestRefresh() }
                }

                override fun onPacket(link: String, json: String) {
                    inbound.trySend(Inbound.MeshFrame(link, json))
                }
            })
        } else if (!on) {
            meshRadio?.stop()
            meshRadio = null
        }
        _state.update { it.copy(meshLinks = meshRadio?.linkCount ?: 0) }
    }

    private fun ConnectionPath?.toKind(): PathKind = when (this) {
        ConnectionPath.DIRECT_LAN -> PathKind.DIRECT_LAN
        ConnectionPath.DIRECT_P2P -> PathKind.DIRECT_NAT
        ConnectionPath.RELAYED -> PathKind.RELAYED
        ConnectionPath.BLUETOOTH -> PathKind.BLUETOOTH
        null -> PathKind.UNKNOWN
    }

    private suspend fun <T> io(block: () -> T): T = withContext(Dispatchers.IO) { block() }

    // ------------------------------------------------------------------ snapshot -> screens

    private fun nameOf(snapshot: SnapshotDto, uid: String): String =
        snapshot.contacts.firstOrNull { it.uid == uid }?.displayName ?: "Friend ${uid.take(4)}"

    private fun linkOf(state: LinkState): LinkStatus = when (state) {
        is LinkState.Connected -> LinkStatus.CONNECTED
        is LinkState.Connecting, is LinkState.Reconnecting -> LinkStatus.CONNECTING
        else -> LinkStatus.OFFLINE
    }

    private fun pathOf(state: LinkState): ConnectionPath? = (state as? LinkState.Connected)?.path?.let {
        when (it) {
            PathKind.DIRECT_LAN -> ConnectionPath.DIRECT_LAN
            PathKind.DIRECT_NAT -> ConnectionPath.DIRECT_P2P
            PathKind.RELAYED -> ConnectionPath.RELAYED
            PathKind.BLUETOOTH -> ConnectionPath.BLUETOOTH
            PathKind.UNKNOWN -> null
        }
    }

    private fun deliveryOf(d: Delivery): DeliveryState = when (d) {
        Delivery.QUEUED -> DeliveryState.QUEUED
        Delivery.SENT -> DeliveryState.SENT
        Delivery.DELIVERED -> DeliveryState.DELIVERED
        Delivery.READ -> DeliveryState.READ
        Delivery.FAILED -> DeliveryState.FAILED
        Delivery.EXPIRED -> DeliveryState.EXPIRED
        Delivery.CANCELLED -> DeliveryState.CANCELLED
    }

    private fun stageOf(c: uniffi.privcord_ffi.ContactDto): com.duochat.app.data.ConnectionStage =
        com.duochat.app.data.connectionStage(
            com.duochat.app.data.StageFacts(
                connected = c.link is LinkState.Connected,
                connecting = c.link is LinkState.Connecting || c.link is LinkState.Reconnecting,
                awaitingAcceptance = c.awaitingAcceptance,
                signaling = hubStatus(),
                attempts = attempts[c.uid] ?: 0,
                sawPeerReply = heardFrom[c.uid] == true,
            ),
            c.displayName,
        )

    private fun diagnosisOf(c: uniffi.privcord_ffi.ContactDto): com.duochat.app.data.Diagnosis? {
        if (c.link is LinkState.Connected) {
            attempts.remove(c.uid)
            heardFrom.remove(c.uid)
            return null
        }
        // Added from their card and not added back yet: nothing can connect until they accept, so say that instead of
        // showing a connection that just never starts.
        if (c.awaitingAcceptance) {
            return com.duochat.app.data.Diagnosis(
                "awaiting-acceptance",
                "Waiting for ${c.displayName} to add you back. They will see a request in PrivCord and need to tap Accept; " +
                    "once they do, you connect. If they have not seen it, ask them to open the app.",
                emptyList(),
            )
        }
        if (networkConfig().torMode) {
            return com.duochat.app.data.Diagnosis(
                if (torRunning) "tor" else "tor-down",
                if (torRunning) {
                    "Private mode: messages go through Tor and the relays, so nobody sees this phone's address. They take a few seconds; files and live connections are off."
                } else {
                    "Tor isn't running, so nothing is sent (Private mode never goes around it). Open Orbot and start it."
                },
                if (torRunning) emptyList() else listOf(com.duochat.app.data.DiagnosisAction.OPEN_CONNECTION_SETTINGS),
            )
        }
        // "Hide my IP" with no relay to hide behind: every link fails (it never falls back to a direct one). Say why.
        if (networkConfig().forceRelay && !networkConfig().hasTurn) {
            return com.duochat.app.data.Diagnosis(
                "relay-missing",
                "\"Hide my IP address from friends\" is on, but no relay (TURN) server is set up, so no connection can be made. " +
                    "Add one in Settings > Connection, turn that switch off, or use Private mode (Tor).",
                listOf(com.duochat.app.data.DiagnosisAction.OPEN_CONNECTION_SETTINGS),
            )
        }
        // No network at all: say so at once, not after several attempts that cannot work.
        if (!com.duochat.app.engine.EngineHost.online) {
            return com.duochat.app.data.Diagnosis(
                "offline",
                "This phone is offline. Messages wait here and go out as soon as it is back online" +
                    (if (networkConfig().bluetooth) ", or over Bluetooth when ${c.displayName} is nearby." else "."),
                emptyList(),
            )
        }
        val tried = attempts[c.uid] ?: return null
        val web = links[c.uid]
        val cfg = networkConfig()
        return diagnoseConnection(
            ConnectionFacts(
                signaling = hubStatus(),
                attempts = tried,
                sawPeerReply = heardFrom[c.uid] == true,
                localCandidates = web?.lastCandidates,
                iceState = web?.iceState,
                hasTurn = cfg.turn.isNotEmpty(),
                storeForward = cfg.relaysMessages,
            ),
            c.displayName,
        )
    }

    private fun publish(s: SnapshotDto, historyChat: String?) {
        val self = s.ownUid ?: return
        refreshBluetooth()
        val contacts = s.contacts.sortedBy { it.displayName.lowercase() }.map { c ->
            ContactView(
                c.uid, c.displayName, if (c.verified) ContactTrust.VERIFIED else ContactTrust.INTRODUCED,
                c.introducedBy?.let { nameOf(s, it) }, c.checked, linkOf(c.link), pathOf(c.link), c.safetyNumber,
                direct = c.canMessage,
                diagnosis = diagnosisOf(c),
                stage = stageOf(c),
                chatRequested = c.chatRequested,
            )
        }
        val groups = s.groups.map { g ->
            val members = g.members.map { m ->
                val contact = s.contacts.firstOrNull { it.uid == m.uid }
                MemberView(
                    m.uid, if (m.uid == self) "You" else nameOf(s, m.uid), m.uid == self, m.admin, null,
                    contact?.let { if (it.verified) ContactTrust.VERIFIED else ContactTrust.INTRODUCED },
                    if (m.uid == self) null else contact?.let { linkOf(it.link) },
                    canMessage = m.uid != self && (contact?.canMessage == true),
                )
            }.sortedWith(compareBy({ !it.isMe }, { !it.isAdmin }, { it.name.lowercase() }))
            val iAmMember = g.members.any { it.uid == self }
            GroupView(
                g.id, g.name, members, iAmMember, g.amAdmin, if (iAmMember) null else "You left",
                g.connected.toInt(), full = g.full, maxMembers = g.maxMembers.toInt(),
            )
        }.sortedBy { it.name.lowercase() }

        val shaped = HashMap<String, List<ChatMessage>>()
        val people = s.channelPeople.associate { it.uid to it.name }
        val muted = s.muted.toSet()
        // A person we only know from a channel: the name they chose plus a short id, so two "Alex" can be told apart.
        fun channelLabel(uid: String): String =
            (if (uid == self) ownName().takeIf { it.isNotBlank() } else people[uid]).let { (it ?: "Anonymous") + " #" + uid.take(4) }
        val groupIds = s.groups.map { it.id }.toSet()
        val conversations = s.conversations.associateBy { it.id }
        if (historyChat != null) shaped[historyChat] = emptyList()
        historyChat?.let(conversations::get)?.let { conv ->
            val visibleMessages = if (conv.id.startsWith("chan:")) conv.messages.filter { it.sender !in muted } else conv.messages
            val byId = conv.messages.associateBy { it.id }
            val previousById = _state.value.messages[conv.id].orEmpty().associateBy { it.messageId }
            val mapped = visibleMessages.mapIndexed { index, m ->
                val replied = m.replyTo?.let(byId::get)
                val unreadFrom = visibleMessages.size - conv.unread.toInt()
                val reactions = LinkedHashMap<String, String>()
                for (chip in m.reactions) {
                    if (chip.mine) reactions[self] = chip.emoji
                    val others = chip.count.toInt() - if (chip.mine) 1 else 0
                    for (i in 0 until others) reactions["r:${chip.emoji}:$i"] = chip.emoji
                }
                val groupMessage = conv.id in groupIds && !m.isFile
                val (text, mentionsMe) = if (groupMessage) displayMentions(m.text, self) else m.text to false
                val shapedMessage = ChatMessage(
                    messageId = m.id, clientMessageId = m.id, senderId = m.sender, text = text,
                    mentionsMe = mentionsMe,
                    clientCreatedAt = m.createdAt, deliveryState = deliveryOf(m.delivery),
                    readAt = if (m.sender == self || index < unreadFrom) 1L else null,
                    conversationId = conv.id, totalRecipients = m.total.toInt(),
                    deliveredTo = (m.total.toInt() - m.pending.toInt()).coerceAtLeast(0),
                    type = if (m.isFile) MessageType.FILE else MessageType.TEXT,
                    replyTo = m.replyTo?.let { ReplyRef(it, replied?.let { r -> nameOf(s, r.sender) } ?: "", if (conv.id in groupIds) displayMentions(replied?.text.orEmpty()).first else replied?.text.orEmpty()) },
                    file = if (m.isFile) FileMeta(m.text, m.fileMime, m.fileSize.toLong().coerceAtMost(Int.MAX_VALUE.toLong()).toInt(), "") else null,
                    senderName = if (conv.id.startsWith("chan:")) channelLabel(m.sender) else null,
                    deleted = m.deleted, reactions = reactions,
                )
                previousById[m.id]?.takeIf { it == shapedMessage } ?: shapedMessage
            }
            shaped[conv.id] = mapped
        }

        // Files still arriving: a bubble per file with its progress bar, replaced by the real message when it is whole.
        incoming.entries.removeIf { (id, f) ->
            (System.currentTimeMillis() - f.seen > 90_000L).also { old -> if (old) progress.remove(id) }
        }
        for ((id, f) in incoming) {
            val have = shaped[f.conversation].orEmpty()
            if (have.any { it.messageId == id }) continue
            val sender = f.sender
            val placeholder = ChatMessage(
                messageId = id, clientMessageId = id, senderId = sender, text = f.name,
                clientCreatedAt = f.since, deliveryState = DeliveryState.DELIVERED, readAt = null,
                conversationId = f.conversation, type = MessageType.FILE,
                file = FileMeta(f.name, "application/octet-stream", f.size.coerceAtMost(Int.MAX_VALUE.toLong()).toInt(), ""),
            )
            // Sit where the file started, not at the bottom: newer messages go below it.
            val at = have.indexOfFirst { it.clientCreatedAt > f.since }.let { if (it < 0) have.size else it }
            shaped[f.conversation] = have.take(at) + placeholder + have.drop(at)
        }

        val summaries = ArrayList<ChatSummary>()
        if (self.isNotEmpty()) {
            val saved = conversations[self]
            summaries += ChatSummary(
                self, false, "Saved messages", saved?.last?.text, saved?.last?.at ?: 0L,
                0, LinkStatus.OFFLINE, "Send to yourself",
            )
        }
        for (c in contacts.filter { it.direct }) {
            val conv = conversations[c.uid]
            summaries += ChatSummary(
                c.uid, false, c.name, conv?.last?.text, conv?.last?.at ?: 0L, conv?.unread?.toInt() ?: 0, c.link,
                when (c.link) {
                    LinkStatus.CONNECTED -> "Connected"
                    LinkStatus.CONNECTING -> "Connecting…"
                    LinkStatus.OFFLINE -> "Waiting for ${c.name}"
                },
            )
        }
        for (g in groups) {
            val conv = conversations[g.groupId]
            val others = g.members.count { !it.isMe }
            summaries += ChatSummary(
                g.groupId, true, g.name,
                conv?.last?.let { (if (it.own) "You" else nameOf(s, it.sender)) + ": " + displayMentions(it.text).first },
                conv?.last?.at ?: 0L, conv?.unread?.toInt() ?: 0,
                if (g.connectedCount > 0) LinkStatus.CONNECTED else LinkStatus.OFFLINE,
                g.exitNote ?: "${g.members.size} members" + if (others > 0) " · ${g.connectedCount} connected" else "",
            )
        }
        val online = hubStatus() == SignalingStatus.ONLINE
        for (name in s.channels) {
            val id = "chan:$name"
            val conv = conversations[id]
            summaries += ChatSummary(
                id, true, "# $name", conv?.last?.takeIf { it.sender !in muted }?.let { channelLabel(it.sender) + ": " + it.text }, conv?.last?.at ?: 0L,
                conv?.unread?.toInt() ?: 0, if (online || (meshRadio?.linkCount ?: 0) > 0) LinkStatus.CONNECTED else LinkStatus.OFFLINE, "Public channel",
            )
        }
        summaries.sortByDescending { it.lastAt }

        // A message deleted for everyone since the last look must not stay readable in its chat's notification.
        val before = _state.value.messages
        shaped.forEach { (conversation, list) ->
            val was = before[conversation]?.associateBy { it.messageId } ?: return@forEach
            if (list.any { m -> m.deleted && was[m.messageId]?.deleted == false }) {
                com.duochat.app.notifications.DuoNotifications.clear(app, conversation)
            }
        }

        _state.update {
            it.copy(
                prefs = prefs, meshHops = meshHops, contacts = contacts, groups = groups, chats = summaries, messages = shaped,
                pagedHistory = true, displayedHistory = historyChat, historyRevision = historyRevision,
                earlier = s.older.filter { o -> o.conversation == historyChat && o.count > 0uL }
                    .associate { o -> o.conversation to o.count.coerceAtMost(Int.MAX_VALUE.toULong()).toInt() },
                queuedCount = s.queued.toInt(), groupOnly = groupOnly,
                channels = s.channels.map { name ->
                    ChannelView("chan:$name", name, s.conversations.firstOrNull { c -> c.id == "chan:$name" }?.unread?.toInt() ?: 0, online)
                },
                invite = s.invite?.let { inv -> ActiveInvite(inv.words, inv.expiresAt) },
                requests = s.requests.map { r -> InviteRequest(r.uid, r.name, r.safetyNumber, r.inGroup) },
                devices = s.devices.map { d ->
                    com.duochat.app.data.DeviceInfo(
                        d.id, d.name, d.addedAt, d.thisDevice, d.lastSeen, d.stale, d.removalAt, d.syncConfirmed,
                        d.mediaSyncEnabled, d.mediaPendingFiles, d.mediaPendingBytes, d.mediaReportedAt,
                    )
                },
                holdsAccountKey = s.holdsAccountKey,
                syncLost = s.syncLost.toLong(),
                scheduled = s.scheduled.map { m -> com.duochat.app.data.ScheduledMessage(m.id, m.target, m.group, m.text, m.at) },
                usage = com.duochat.app.data.UsageInfo(
                    s.usage.messages.toLong(), s.usage.files.toLong(), s.usage.fileBytes.toLong(),
                    s.usage.contacts.toLong(), s.usage.syncEntries.toLong(),
                ),
                legacyGroups = s.legacyGroups.map { g ->
                    com.duochat.app.data.LegacyGroup(g.oldId, g.name, g.members.map { m -> nameOf(s, m) }, g.missing.toInt())
                },
                answer = s.answer?.let { a ->
                    InviteAnswer(
                        a.uid, nameOf(s, a.uid),
                        if (a.status == FfiAnswerState.SENT) AnswerState.SENT else AnswerState.FAILED,
                        if (a.status == FfiAnswerState.SENT) null else "Could not reach them.",
                    )
                },
                linkCount = s.contacts.count { c -> c.link is LinkState.Connected },
                signaling = hubStatus(),
                transfers = progress.toMap(),
                meshLinks = meshRadio?.linkCount ?: 0,
                notice = notice ?: it.notice,
            )
        }
    }

    // ------------------------------------------------------------------ screen actions

    private suspend fun <T> call(block: PrivcordEngine.() -> T): Result<T> = runCatching {
        val e = engine ?: throw IllegalStateException("Chat is not ready yet.")
        try {
            withContext(Dispatchers.IO) { e.block() }
        } catch (t: uniffi.privcord_ffi.FfiException) {
            throw IllegalStateException(friendly(t))
        }
    }.onFailure {
        // Many callers discard the result (a reaction, a deletion, a rename). A failure is then at least in the diagnostics
        // log (the person's own, on their device) instead of nowhere.
        com.duochat.app.engine.Diag.log("engine", "call failed", it.message.orEmpty().take(120))
    }.also { requestRefresh() }

    private fun friendly(t: uniffi.privcord_ffi.FfiException): String = when (t) {
        is uniffi.privcord_ffi.FfiException.EmptyMessage -> "Write something first."
        is uniffi.privcord_ffi.FfiException.MessageTooLong -> "That message is too long."
        is uniffi.privcord_ffi.FfiException.DirectNotAllowed -> "Direct messages with this person are off (group-only)."
        is uniffi.privcord_ffi.FfiException.InvalidCard -> "That is not a valid invite. Check the words, or ask your friend to share it again."
        is uniffi.privcord_ffi.FfiException.OwnCard -> "That is your own invite. Send it to a friend instead."
        is uniffi.privcord_ffi.FfiException.UnknownContact -> "Unknown friend."
        is uniffi.privcord_ffi.FfiException.BadFile -> "That file cannot be sent. It must not be empty, and can be 2 GB at most (50 MB in a group)."
        is uniffi.privcord_ffi.FfiException.OutboxFull -> "The outgoing queue is full. Let pending messages deliver, or cancel some before sending."
        is uniffi.privcord_ffi.FfiException.DiskFull -> "There is not enough free space on this phone for a file this big."
        is uniffi.privcord_ffi.FfiException.Busy -> "The app is busy. Try again in a moment."
        is uniffi.privcord_ffi.FfiException.GroupFull -> "That group is full (10 members at most)."
        is uniffi.privcord_ffi.FfiException.NoSuchGroup -> "That group no longer exists."
        is uniffi.privcord_ffi.FfiException.Storage, is uniffi.privcord_ffi.FfiException.SecureStorage -> "This phone could not save that. Check free storage and try again."
        is uniffi.privcord_ffi.FfiException.InviteNotFound -> "Could not find that invite. Check the words, or ask your friend to share it again."
        is uniffi.privcord_ffi.FfiException.InvalidInvite -> "That is not a valid invite. Check the words, or ask your friend to share it again."
        is uniffi.privcord_ffi.FfiException.NoSignaling -> when (hubStatus()) {
            SignalingStatus.CONNECTING -> "Still connecting to the connection service. Wait a few seconds and try again."
            SignalingStatus.ERROR -> "Could not reach the connection service just now. Check your internet connection and try again, or use the long invite."
            else -> "No connection service is set up, so six words cannot be looked up. Turn one on in Settings > Connection, or use the long invite."
        }
        is uniffi.privcord_ffi.FfiException.WeakPassphrase -> "Use a longer backup passphrase: at least 12 characters."
        is uniffi.privcord_ffi.FfiException.BackupUnreadable -> "That backup could not be opened. Check the passphrase, or that it is a PrivCord backup."
        is uniffi.privcord_ffi.FfiException.BackupNotYours -> "That backup belongs to a different account (another recovery phrase)."
        is uniffi.privcord_ffi.FfiException.BackupIncomplete -> "Some attachments are not on this phone yet. Let file and voice message sync finish, then try the backup again."
        is uniffi.privcord_ffi.FfiException.InvalidPhrase -> "That is not your account's recovery phrase."
        is uniffi.privcord_ffi.FfiException.UnknownDevice -> "That device is not on your account's list any more."
        else -> t.message ?: "That did not work."
    }

    private fun say(text: String) {
        notice = text
        _state.update { it.copy(notice = text) }
    }

    private fun applyOwnName() {
        val name = ownName()
        if (name.isNotBlank()) runCatching { engine?.setDisplayName(name) }
    }

    private fun markOpen(id: String) {
        scope.launch {
            call {
                if (visible && openChat == id) {
                    com.duochat.app.notifications.DuoNotifications.clear(app, id)
                    if (id.startsWith("chan:") || isGroupNow(id)) markConversationRead(id) else markRead(id)
                }
            }
        }
    }

    private fun cancelAutomaticBluetoothSearch() {
        val search = automaticBleSearch
        automaticBleSearch = null
        if (search != null && !search.second.isOpen && bleLinks.remove(search.first, search.second)) {
            search.second.close()
            refreshBluetooth()
        }
    }

    override fun setVisible(isVisible: Boolean) {
        visible = isVisible
        inbound.trySend(Inbound.RefreshDialPolicy())
        lan?.refreshPolicy()
        if (!isVisible && networkConfig().transportMode.allowsInternet) {
            cancelAutomaticBluetoothSearch()
        }
        requestRefresh()
        // Back in the app: whatever dropped while it was away is dialled now, not after the retry delay it earned meanwhile.
        if (isVisible) {
            _state.update { it.copy(draftRevision = it.draftRevision + 1) }
            scope.launch { io { runCatching { engine?.resetDialBackoff(null) } } }
        }
        openChat?.let { id -> if (isVisible) markOpen(id) }
    }

    override fun setOpenChat(conversationId: String?) {
        if (openChat != conversationId) {
            earlierLimit = 0
            openChat = conversationId
            requestRefresh()
        }
        inbound.trySend(Inbound.RefreshDialPolicy())
        if (visible && conversationId != null) markOpen(conversationId)
    }

    override fun clearNotice() {
        notice = null
        _state.update { it.copy(notice = null, error = null) }
    }

    override fun onOwnNameChanged() {
        scope.launch { io { applyOwnName() } }
    }

    override fun ownCard(): String = engine?.ownCard(ownName().ifBlank { null }) ?: ""

    /**
     * A full invite (long text) is accepted at once. Six words start a search on the signaling relays: the engine tells
     * us with InviteFound or InviteLookupFailed, and only then can the words be accepted.
     */
    override suspend fun addFriend(text: String): Result<String> {
        val waiter = CompletableDeferred<Boolean>()
        lookup = waiter
        try {
            val preview = call { previewInvite(text) }
            if (preview.isFailure) return Result.failure(preview.exceptionOrNull() ?: IllegalStateException("That did not work."))
            if (preview.getOrNull() == null) {
                // Six words: the search is running.
                val found = withTimeoutOrNull(LOOKUP_WAIT_MS) { waiter.await() } ?: false
                if (!found) {
                    return Result.failure(
                        IllegalStateException(
                            if (hubStatus() == SignalingStatus.ONLINE) "Could not find that invite. Check that the words match and ask your friend to open PrivCord. If the words expired, ask for a new invite. (${sockets.describe()})"
                            else "Could not reach the connection service to look up those words. Check your internet, then try again. (${sockets.describe()})",
                        ),
                    )
                }
            }
            return call { acceptInvite(text) }.also {
                if (it.isSuccess) say("Added. Connecting automatically whenever you are both online.")
            }
        } finally {
            lookup = null
        }
    }

    override fun retryAnswer() { scope.launch { call { retryAnswer() } } }
    override fun clearAnswer() { scope.launch { call { clearAnswer() } } }

    override suspend fun deleteMessage(messageId: String, everyone: Boolean) { call { deleteMessage(messageId, everyone) } }
    override suspend fun react(messageId: String, emoji: String) { call { react(messageId, emoji) } }

    override fun search(query: String, limit: Int): List<SearchHit> {
        val e = engine ?: return emptyList()
        val s = last ?: return emptyList()
        return runCatching {
            e.search(query, limit.toUInt()).map { h ->
                val group = s.groups.firstOrNull { it.id == h.conversation }
                SearchHit(
                    h.messageId, h.conversation,
                    if (h.conversation == s.ownUid) "Saved messages" else s.contacts.firstOrNull { it.uid == h.conversation }?.displayName
                        ?: group?.name ?: h.conversation,
                    nameOf(s, h.sender), if (group == null) h.text else displayMentions(h.text).first, h.at,
                )
            }
        }.getOrDefault(emptyList())
    }

    override suspend fun exportBackup(passphrase: String): Result<String> = call {
        check(!privateProfileActive) { "Backups are unavailable in private profiles." }
        exportBackup(passphrase)
    }

    override suspend fun importBackup(text: String, passphrase: String): Result<String> = call {
        check(!privateProfileActive) { "Backups are unavailable in private profiles." }
        importBackup(text, passphrase)
    }.map {
        "Restored ${it.friends} friends, ${it.groups} groups and ${it.messages} messages."
    }

    override suspend fun joinChannel(raw: String, persist: Boolean): Result<String> {
        // A channel needs the connection service or the Bluetooth mesh; with neither it could never carry a message.
        val network = networkConfig()
        if ((!network.transportMode.allowsInternet || network.signaling.isEmpty()) && meshRadio == null) {
            return Result.failure(IllegalStateException("Channels need a connection service (Settings > Connection) or the Bluetooth mesh (Settings)."))
        }
        return call { joinChannel(raw) }
    }
    override suspend fun leaveChannel(conversationId: String): Result<Unit> = call { leaveChannel(conversationId.removePrefix("chan:")) }.also { requestRefresh() }
    override fun muteSender(uid: String) { scope.launch { call { setMuted(uid, true) } } }

    override suspend fun createInvite(): Result<ActiveInvite> {
        // Just back from another app (the words are sent from somewhere else), the connection service is still reconnecting:
        // wait for it a few seconds instead of failing.
        var waited = 0
        while (hubStatus() == SignalingStatus.CONNECTING && waited < 8_000) { delay(250); waited += 250 }
        return call { createInvite() }.map { ActiveInvite(it.words, it.expiresAt) }
    }
    override fun closeInvite() { scope.launch { call { stopInvite() } } }
    override suspend fun acceptRequest(uid: String): Result<String> = call { acceptRequest(uid) }
    override fun dismissRequest(uid: String) { scope.launch { call { dismissRequest(uid) } } }

    override suspend fun markChecked(uid: String) { call { setChecked(uid, true) } }

    override suspend fun renameFriend(uid: String, name: String): Result<Unit> = call { renameContact(uid, name) }

    /** Why a friend cannot be removed right now, or null: someone you share a group with stays until you leave the group. */
    override fun removeBlocker(uid: String): String? {
        val snapshot = last ?: return null
        val me = snapshot.ownUid ?: return null
        val shared = snapshot.groups.firstOrNull { g -> g.members.any { it.uid == uid } && g.members.any { it.uid == me } } ?: return null
        return "${nameOf(snapshot, uid)} is in the group \"${shared.name}\" with you. Leave that group first."
    }

    override suspend fun removeFriend(uid: String): Result<Unit> {
        removeBlocker(uid)?.let { return Result.failure(IllegalStateException(it)) }
        return call { removeContact(uid) }
    }

    override suspend fun repairFriend(uid: String): Result<Unit> = call { repairContact(uid) }.also { requestRefresh() }

    override suspend fun requestChat(uid: String): Result<Unit> = call { requestChat(uid) }.also { requestRefresh() }

    override fun setAcceptRequests(value: Boolean) {
        scope.launch { call { setAcceptRequests(value) } }
    }

    override fun setGroupOnly(value: Boolean) {
        groupOnly = value
        scope.launch { call { setGroupOnly(value) } }
    }

    override suspend fun createGroup(name: String, memberUids: List<String>): Result<String> = call { createGroup(name, memberUids) }
    override suspend fun addToGroup(groupId: String, uids: List<String>): Result<Unit> {
        var added = 0
        val result = call {
            uids.forEach { uid -> addGroupMember(groupId, uid); added++ }
        }
        requestRefresh()
        return result.fold(
            onSuccess = { Result.success(Unit) },
            onFailure = { e -> Result.failure(IllegalStateException("Added $added of ${uids.size} members. ${e.message ?: "Could not add the remaining members."}", e)) },
        )
    }
    override suspend fun removeFromGroup(groupId: String, uid: String): Result<Unit> = call { removeGroupMember(groupId, uid) }
    override suspend fun leaveGroup(groupId: String): Result<Unit> =
        call { leaveGroup(groupId) }.onSuccess { com.duochat.app.notifications.DuoNotifications.clear(app, groupId) }

    override suspend fun recreateLegacyGroup(oldId: String): Result<String> = call { recreateLegacyGroup(oldId) }

    override suspend fun dismissLegacyGroup(oldId: String): Result<Unit> = call { dismissLegacyGroup(oldId) }
    override suspend fun renameGroup(groupId: String, name: String): Result<Unit> = call { renameGroup(groupId, name) }

    override suspend fun startDeviceLink(): Result<String> {
        _state.update { it.copy(deviceLink = null) }
        return call { startDeviceLink() }
    }

    override suspend fun startScanLinkOffer(name: String): Result<String> {
        _state.update { it.copy(deviceLink = null) }
        return call { startScanLinkOffer(name.trim().ifEmpty { "Phone" }) }
    }

    override suspend fun submitLinkCode(digits: String): Result<Boolean> = call { submitLinkCode(digits) }

    override suspend fun hostScannedLink(code: String): Result<Unit> {
        _state.update { it.copy(deviceLink = null) }
        return call { hostScannedLink(code.trim()) }
    }

    override suspend fun joinDeviceLink(code: String, name: String): Result<Unit> {
        _state.update { it.copy(deviceLink = null) }
        return call { joinDeviceLink(code.trim(), name.trim().ifEmpty { "Phone" }) }
    }

    override suspend fun confirmDeviceLink(accept: Boolean): Result<Unit> = call { confirmDeviceLink(accept) }

    override fun cancelDeviceLink() {
        _state.update { it.copy(deviceLink = null) }
        val e = engine ?: return
        scope.launch(Dispatchers.IO) { runCatching { e.cancelDeviceLink() } }
    }

    override suspend fun scheduleMessage(conversationId: String, text: String, at: Long): Result<Unit> {
        return call { scheduleMessage(conversationId, isGroupNow(conversationId), text, at) }
    }

    override suspend fun cancelScheduled(id: String): Result<Unit> = call { cancelScheduled(id) }

    override suspend fun togglePin(conversationId: String): Result<Unit> = call { togglePin(conversationId) }.also { requestRefresh() }
    override suspend fun markChatRead(conversationId: String): Result<Unit> =
        call { markConversationRead(conversationId) }.onFailure { say("Could not mark the chat as read.") }
    override suspend fun setArchived(conversationId: String, archived: Boolean): Result<Unit> = call { setArchived(conversationId, archived) }.also { requestRefresh() }
    override suspend fun setMuteUntil(conversationId: String, untilMs: Long): Result<Unit> = call { setMuteUntil(conversationId, untilMs) }.also { requestRefresh() }
    override suspend fun setQuietHours(enabled: Boolean, from: Int, to: Int): Result<Unit> = call { setQuietHours(enabled, from.toUShort(), to.toUShort()) }.also { requestRefresh() }

    private fun transferWifi(): Boolean {
        val cm = app.getSystemService(android.net.ConnectivityManager::class.java) ?: return false
        return cm.getNetworkCapabilities(cm.activeNetwork)?.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) == true
    }

    override fun onTransferNetworkChanged() {
        scope.launch { withContext(Dispatchers.IO) {
            runCatching { engine?.chatTool("wifi_available", "", transferWifi().toString()) }
        } }
    }

    override suspend fun chatTool(action: String, id: String, value: String): Result<String> {
        val current = engine ?: return Result.failure(IllegalStateException("Chat is not ready."))
        return runCatching { withContext(Dispatchers.IO) {
            if (action == "file_transfer_settings" || action == "wifi_only") {
                current.chatTool("wifi_available", "", transferWifi().toString())
            }
            current.chatTool(action, id, value)
        } }
    }

    override suspend fun syncNow(): Result<Unit> {
        lan?.refreshPolicy()
        return call { chatTool("sync_now", "", ""); Unit }
    }
    override suspend fun setSilent(conversationId: String, silent: Boolean): Result<Unit> = call { setSilent(conversationId, silent) }.also { requestRefresh() }
    override suspend fun messageReceiptsJson(messageId: String): String = call { messageReceiptsJson(messageId) }.getOrDefault("[]")
    override suspend fun meshHopsJson(): String = call { meshHopsJson() }.getOrDefault("{}")

    override suspend fun insight(name: String, inputJson: String): String =
        call { insight(name, inputJson) }.getOrDefault("[]")

    override suspend fun diagnosticsJson(appJson: String): String = call { diagnosticsJson(appJson) }.getOrDefault("{}")

    override suspend fun selfTestJson(): String = call { selfTestJson() }.getOrDefault("[]")

    override fun diagLog(category: String, event: String, detail: String) {
        runCatching { engine?.diagLog(category, event, detail) }
    }

    override suspend fun diagExport(about: String): String = call { diagExport(about) }.getOrThrow()

    override suspend fun diagClear() { call { diagClear() }.getOrThrow() }

    override suspend fun setDiagEnabled(on: Boolean) {
        call { setDiagEnabled(on) }.getOrThrow()
        com.duochat.app.engine.Diag.on = on
    }

    override suspend fun diagStatusJson(): String = call { diagStatusJson() }.getOrThrow()

    override suspend fun setSecureScreen(on: Boolean) { call { setSecureScreen(on) }.also { requestRefresh() } }
    override suspend fun setSyncMedia(on: Boolean) { call { setSyncMedia(on) }.also { requestRefresh() } }

    override suspend fun storageByChatJson(): String = call { storageByChatJson() }.getOrDefault("[]")

    override suspend fun quickSendTimes(): List<Pair<String, Long>> =
        LocalScheduleTimes.choices(System.currentTimeMillis(), java.time.ZoneId.systemDefault())
            .map { (label, at) -> label to at }

    override suspend fun deviceRemoval(action: com.duochat.app.data.DeviceRemoval): Result<Unit> = call {
        when (action) {
            is com.duochat.app.data.DeviceRemoval.Request -> requestDeviceRemoval(action.deviceId)
            is com.duochat.app.data.DeviceRemoval.Cancel -> cancelDeviceRemoval(action.deviceId)
            is com.duochat.app.data.DeviceRemoval.Now -> removeDeviceNow(action.deviceId, action.phrase.trim(), action.passphrase)
        }
    }

    private fun isGroup(id: String): Boolean = last?.groups?.any { it.id == id } == true

    /**
     * [isGroup] from the engine itself when [last] does not know [id]: with the screen closed the snapshot is not
     * refreshed, so a group joined since then (a reply from its notification) was sent as a message to a friend and failed.
     */
    private fun PrivcordEngine.isGroupNow(id: String): Boolean {
        if (isGroup(id)) return true
        val known = last
        if (known != null && (id == known.ownUid || known.contacts.any { it.uid == id })) return false
        return runCatching { snapshotRecent(0u).groups.any { it.id == id } }.getOrDefault(false)
    }

    override suspend fun send(conversationId: String, rawText: String, replyToId: String?): Result<Unit> = call {
        when {
            conversationId.startsWith("chan:") -> sendChannelMessage(conversationId.removePrefix("chan:"), rawText)
            isGroupNow(conversationId) -> sendGroupMessage(conversationId, rawText, replyToId)
            else -> sendMessage(conversationId, rawText, replyToId)
        }
        Unit
    }

    override suspend fun sendFile(
        conversationId: String, rawName: String, mime: String, bytes: ByteArray, replyToId: String?,
    ): Result<Unit> = call {
        if (isGroupNow(conversationId)) sendGroupFile(conversationId, rawName, mime, bytes, replyToId)
        else sendFile(conversationId, rawName, mime, bytes, replyToId)
        Unit
    }

    override suspend fun sendFileFrom(
        conversationId: String, rawName: String, mime: String, file: java.io.File, replyToId: String?,
    ): Result<Unit> = call {
        if (isGroupNow(conversationId)) sendGroupFilePath(conversationId, rawName, mime, file.absolutePath, replyToId)
        else sendFilePath(conversationId, rawName, mime, file.absolutePath, replyToId)
        Unit
    }

    override suspend fun saveFileTo(messageId: String, dest: java.io.File): FileMeta? =
        call { saveFilePath(messageId, dest.absolutePath) }.getOrNull()?.let { FileMeta(it.name, it.mime, dest.length().toInt(), "") }

    override suspend fun getFile(messageId: String): Pair<FileMeta, ByteArray>? =
        call { loadFile(messageId) }.getOrNull()?.let { FileMeta(it.name, it.mime, it.data.size, "") to it.data }

    override suspend fun retry(messageId: String) {
        // Send it again from the start (a refused file, say), and dial now instead of waiting out the retry delay.
        call { retryMessage(messageId) }
        io { runCatching { engine?.resetDialBackoff(null) } }
        requestRefresh()
    }

    override suspend fun clearChat(conversationId: String) {
        val report = call { wipeConversation(conversationId, false) }.getOrNull()
        // The chat's notification holds the latest messages as text: it goes with them.
        com.duochat.app.notifications.DuoNotifications.clear(app, conversationId)
        if (report?.complete != true) say("Could not delete all chat history. You can try again.")
    }

    override suspend fun clearAllMessages(): Result<Unit> = runCatching {
        // Settings > Your data promises to keep friends and groups: clear each chat as the per-chat clear does, never
        // the emergency erase (that deletes the identity and every contact).
        val s = state.value
        val ids = (s.chats.map { it.id } + s.contacts.map { it.uid } + s.groups.map { it.groupId }).distinct()
        val failed = ids.count { id -> call { wipeConversation(id, false) }.getOrNull()?.complete != true }
        ids.forEach { com.duochat.app.notifications.DuoNotifications.clear(app, it) }
        requestRefresh()
        check(failed == 0) { "Could not clear $failed chat(s). You can try again." }
    }

    override suspend fun clearLocalData() {
        // The engine says what it erased. A failure or an incomplete report used to be dropped here, so the identity and its
        // key were deleted and the person was told everything was gone. The engine goes on from the last finished step when
        // this is run again, so stopping here and saying so is safe.
        val report = call { wipeEverything() }.getOrThrow()
        check(report.complete && report.failedStepIds.isEmpty()) {
            "Some data could not be erased (${report.failedStepIds.joinToString().ifEmpty { "unfinished" }}). Nothing else was removed; try again."
        }
        // Nothing is left to check for: the periodic check stays off until the app is opened again.
        com.duochat.app.notifications.BackgroundCheck.cancel(app)
        check(withContext(Dispatchers.IO) { BitChatKeyStore.erase(app) }) {
            "Could not erase the BitChat identity. Try again."
        }
        secure.deleteIdentity()
        // The database (erased in place above) and its Keystore key go too. It must be closed first, so this engine
        // stops here and waits for the close; the caller starts a fresh one. (A delayed delete on the engine's scope was
        // cancelled by that restart, leaving the file and its key behind.)
        stop()
        withContext(Dispatchers.IO) {
            closer?.join(10_000)
            for (suffix in listOf("", "-wal", "-shm", "-journal")) File(app.noBackupFilesDir, "privcord.db$suffix").delete()
        }
        secure.deleteDatabaseKey()
    }

    /** Settings changed: the sockets follow the new settings, so reopen every mailbox. */
    override fun reloadNetwork() {
        torPolicyChanged.trySend(Unit)
        val network = networkConfig()
        scope.launch { call { setStoreForward(storeForwardAllowed(network)) } }
        val disableWebRtc = !network.transportMode.allowsInternet || network.torMode
        val iceServers = network.iceServers()
        var needsRedial = false
        for ((peer, link) in links.entries.toList()) {
            val disallowed = disableWebRtc || (network.forceRelay && !link.forceRelay)
            val staleAttempt = !link.isOpen && !link.matchesIceServers(iceServers, network.forceRelay)
            if (!disallowed && !staleAttempt) continue
            if (!links.remove(peer, link)) continue
            dialStartedAt.remove(peer)
            if (link.isOpen && bleLinks[peer]?.isOpen != true && lan?.isOpen(peer) != true) {
                stopSender(peer)
                inbound.trySend(Inbound.Down(peer))
            }
            link.close()
            needsRedial = true
        }
        if (disableWebRtc || (network.forceRelay && manual?.transport?.forceRelay == false)) cancelManual()
        if (disableWebRtc) dialStartedAt.clear()
        if (needsRedial && !disableWebRtc) scope.launch { call { resetDialBackoff(null) } }
        if (!network.transportMode.allowsBluetooth) {
            for ((peer, link) in bleLinks.entries.toList()) {
                if (!bleLinks.remove(peer, link)) continue
                if (link.isOpen && links[peer]?.isOpen != true && lan?.isOpen(peer) != true) {
                    stopSender(peer)
                    inbound.trySend(Inbound.Down(peer))
                }
                link.close()
            }
            refreshBluetooth()
        }
        if (!network.transportMode.allowsPassiveBluetooth) cancelAutomaticBluetoothSearch()
        lan?.refreshPolicy()
        applyMeshPolicy()
        backgroundPolicyChanged()
        reconfigureRelay()
    }

    /**
     * The phone moved to another network (Wi-Fi <-> mobile data, or back online). Sockets and half-made links on the old
     * one may look alive for a while but go nowhere: reopen every relay socket and drop connections that never opened.
     * The relay's online callback retries links once signaling can carry the offers. Open links are kept (they close themselves
     * within seconds if their network really went away).
     */
    override fun onPingPolicyChanged(forceFaster: Boolean) {
        if (privateProfileActive) privateRelay?.pingPolicyChanged(forceFaster) else sockets.pingPolicyChanged(forceFaster)
    }

    override fun onNetworkAvailable() {
        onTransferNetworkChanged()
        if (privateProfileActive) privateRelay?.networkChanged(EngineHost.online) else sockets.networkChanged(EngineHost.online)
        lan?.refreshPolicy()
        for ((peer, link) in links.entries.toList()) {
            val stale = when (link.iceState) {
                "disconnected", "failed", "closed" -> true
                else -> false
            }
            val wasOpen = link.isOpen
            if ((!wasOpen || stale) && links.remove(peer, link)) {
                if (wasOpen && lan?.isOpen(peer) != true && bleLinks[peer]?.isOpen != true && links[peer]?.isOpen != true) {
                    stopSender(peer)
                    inbound.trySend(Inbound.Down(peer))
                }
                link.close()
                dialStartedAt.remove(peer)
            }
        }
        scope.launch {
            val network = networkConfig()
            if (!network.transportMode.allowsInternet || network.signaling.isEmpty()) {
                io { runCatching { engine?.resetDialBackoff(null) } }
            }
            requestRefresh()
        }
    }

    private fun lanAvailable(): Boolean {
        val manager = app.getSystemService(android.net.ConnectivityManager::class.java) ?: return false
        val caps = manager.getNetworkCapabilities(manager.activeNetwork) ?: return false
        return caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) ||
            caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_ETHERNET)
    }

    private fun expectedLanPeers(snapshot: SnapshotDto?): Set<String> {
        val account = snapshot?.ownUid ?: return emptySet()
        return snapshot.devices.asSequence().filter { !it.thisDevice && !it.stale }
            .map { "$account.${it.id}" }.toSet()
    }

    // ------------------------------------------------------------------ manual connection codes

    private fun encodeCode(kind: String, sdp: String, card: String): String {
        val json = org.json.JSONObject().put("v", 1).put("kind", kind).put("sdp", sdp).put("card", card).toString()
        return MANUAL_PREFIX + android.util.Base64.encodeToString(
            json.toByteArray(Charsets.UTF_8), android.util.Base64.URL_SAFE or android.util.Base64.NO_WRAP or android.util.Base64.NO_PADDING,
        )
    }

    private fun decodeCode(code: String, expected: String): Pair<String, String> {
        val text = code.trim()
        if (!text.startsWith(MANUAL_PREFIX)) {
            throw IllegalArgumentException("That is not a code from the Rust build. Both phones need the Rust build for manual codes.")
        }
        val json = try {
            org.json.JSONObject(
                String(android.util.Base64.decode(text.removePrefix(MANUAL_PREFIX), android.util.Base64.URL_SAFE or android.util.Base64.NO_WRAP), Charsets.UTF_8),
            )
        } catch (e: Exception) {
            throw IllegalArgumentException("That code is damaged. Copy it again, in full.")
        }
        if (json.optString("kind") != expected) {
            throw IllegalArgumentException(
                if (expected == "answer") "This code is an offer. The other user must paste your offer and send back an answer."
                else "This code is an answer. Paste the offer from the other user instead.",
            )
        }
        return json.getString("sdp") to json.getString("card")
    }

    private fun manualTransport(card: String?): ManualSession<WebRtcTransport> {
        check(!networkConfig().torMode) { "Connection codes make a direct link, which Tor mode turns off. Turn Tor mode off in Settings > Connection to use them." }
        check(networkConfig().transportMode.allowsInternet) { "Connection codes use WebRTC, which this connection mode turns off. Change the transport mode in Settings > Connection to use them." }
        check(!stopped) { "PrivCord has stopped." }
        val session = ManualSession<WebRtcTransport>(card)
        session.transport = WebRtcTransport(
            app, networkConfig().iceServers(), networkConfig().forceRelay,
            object : WebRtcTransport.Handlers {
                override fun onOpen() {
                    scope.launch { if (manual === session) onManualOpen(session) }
                }

                override fun onClose() {
                    val peer = session.bound
                    if (peer != null) {
                        if (!links.remove(peer, session.transport)) return
                        session.transport.close()
                        if (bleLinks[peer]?.isOpen != true && lan?.isOpen(peer) != true) {
                            stopSender(peer)
                            inbound.trySend(Inbound.Down(peer))
                        }
                    } else if (manual === session) cancelManual()
                    else return
                    scope.launch { requestRefresh() }
                }

                override fun onFrame(data: String) {
                    session.frame(data, manual === session) { peer, frame ->
                        if (links[peer] === session.transport) inbound.trySend(Inbound.Frame(peer, frame))
                    }
                }

                override fun onError(message: String) {
                    if (manual === session) say(message)
                }

                // Linked play is not offered over manual-code links.
                override fun onGameFrame(reliable: Boolean, data: ByteArray) = Unit
                override fun onGameChannelOpen(reliable: Boolean) = Unit
                override fun onGameChannelClosed(reliable: Boolean) = Unit
            },
        )
        val old = manual
        manual = session
        _state.update { it.copy(manual = ManualState()) }
        old?.transport?.close()
        return session
    }

    private suspend fun onManualOpen(session: ManualSession<WebRtcTransport>) {
        val card = session.peerCard ?: return
        val preview = call { previewInvite(card) }.getOrNull()
        if (manual !== session) return
        if (preview == null || preview.safetyNumber.isBlank()) {
            cancelManual()
            say("Could not verify the connection code. Exchange fresh codes and try again.")
            return
        }
        _state.update {
            it.copy(
                manual = ManualState(
                    p2pState = P2PState.CONNECTED, connected = true, trust = PeerTrust.UNVERIFIED,
                    safetyNumber = preview.safetyNumber, peerName = preview.name,
                ),
            )
        }
    }

    override suspend fun createManualOffer(): String {
        val card = engine?.ownCard(ownName().ifBlank { null }) ?: throw IllegalStateException("Identity is not ready.")
        val session = manualTransport(null)
        return try {
            encodeCode("offer", session.transport.createOffer(), card).also { check(manual === session) { "Offer cancelled." } }
        } catch (e: Exception) {
            if (manual === session) cancelManual()
            throw e
        }
    }

    override suspend fun applyManualAnswer(code: String) {
        val session = manual ?: throw IllegalStateException("Create an offer before pasting an answer.")
        val (sdp, card) = decodeCode(code, "answer")
        check(manual === session) { "Offer cancelled." }
        session.beginAnswer(card)
        try {
            session.transport.applyAnswer(sdp)
        } catch (e: Exception) {
            session.rejectAnswer()
            throw e
        }
        check(manual === session || session.bound != null) { "Offer cancelled." }
    }

    override suspend fun acceptManualOffer(code: String): String {
        val (sdp, card) = decodeCode(code, "offer")
        val own = engine?.ownCard(ownName().ifBlank { null }) ?: throw IllegalStateException("Identity is not ready.")
        val session = manualTransport(card)
        return try {
            encodeCode("answer", session.transport.acceptOffer(sdp), own).also { check(manual === session) { "Answer cancelled." } }
        } catch (e: Exception) {
            if (manual === session) cancelManual()
            throw e
        }
    }

    /** The user compared the safety number: save the friend and hand the open channel to the engine. */
    override fun confirmManual() {
        val session = manual ?: return
        scope.launch {
            if (manual !== session) return@launch
            val card = session.peerCard ?: return@launch
            val t = session.transport
            if (!t.isOpen || _state.value.manual.safetyNumber.isNullOrBlank() || !session.beginConfirmation()) return@launch
            val uid = call { acceptInvite(card) }.getOrElse {
                session.retryConfirmation()
                say(it.message ?: "Could not add them.")
                return@launch
            }
            if (manual !== session || !t.isOpen) return@launch
            call { setChecked(uid, true) }.getOrElse {
                session.retryConfirmation()
                say("Could not save verification. Try confirming again.")
                return@launch
            }
            if (manual !== session || !t.isOpen) return@launch
            stopSender(uid)
            links.put(uid, t)?.close()
            session.bind(uid, {
                inbound.trySend(Inbound.Up(uid, PathKind.UNKNOWN, LinkKind.ENCRYPTED))
            }) { peer, frame -> inbound.trySend(Inbound.Frame(peer, frame)) }
            manual = null
            scope.launch {
                val path = runCatching { t.connectionPath() }.getOrNull()
                if (path != null) io { if (links[uid] === t) runCatching { engine?.setLinkPath(uid, path.toKind()) } }
            }
            _state.update { it.copy(manual = ManualState()) }
            say("Added. Both phones have to confirm within a few seconds for the secure link to finish.")
            requestRefresh()
        }
    }

    override fun cancelManual() {
        val session = manual
        manual = null
        session?.transport?.close()
        _state.update { it.copy(manual = ManualState()) }
    }

    private companion object {
        // Two 12-second ICE gathers plus signaling and connectivity checks.
        const val OFFER_TIMEOUT_MS = 35_000L
        const val LOOKUP_WAIT_MS = 42_000L
        const val PUT_WAIT_MS = 30_000L
        const val PUT_RETRY_MS = 100L
        const val MANUAL_PREFIX = "RUST1:"
        const val BLE_SEARCH_MS = 30_000L
        /** As many messages as a chat's notification shows (DuoNotifications keeps the last six). */
        const val SHOWN_MESSAGES = 6
        // Android's shared scan throttle can wait 30 seconds before letting a new scan start.
        const val BLE_MANUAL_SEARCH_MS = 60_000L
        const val BLE_RETRY_MS = 60_000L

        /** Messages of each chat in a snapshot; "Load earlier" adds this many more. */
        const val WINDOW = 200
        const val EARLIER_PAGE = 100
    }
}
