package com.duochat.app.p2p

import android.content.Context
import android.os.Handler
import android.os.Looper
import com.duochat.app.data.ConnectionPath
import com.duochat.app.data.classifyConnectionPath
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import org.webrtc.DataChannel
import org.webrtc.IceCandidate
import org.webrtc.MediaConstraints
import org.webrtc.MediaStream
import org.webrtc.PeerConnection
import org.webrtc.PeerConnectionFactory
import org.webrtc.RTCStatsReport
import org.webrtc.RtpReceiver
import org.webrtc.SdpObserver
import org.webrtc.SessionDescription
import java.nio.ByteBuffer
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

class WebRtcTransport(
    private val context: Context,
    private val iceServers: List<PeerConnection.IceServer>,
    internal val forceRelay: Boolean,
    private val handlers: Handlers,
) : LinkTransport {
    interface Handlers {
        fun onOpen()
        fun onClose()
        fun onFrame(data: String)
        fun onError(message: String)
        /** One binary game frame arrived, on the reliable channel if [reliable]. */
        fun onGameFrame(reliable: Boolean, data: ByteArray)
        /** One of this peer's game channels opened. */
        fun onGameChannelOpen(reliable: Boolean)
        /** One of this peer's game channels closed (the chat channel is unaffected). */
        fun onGameChannelClosed(reliable: Boolean)
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    @Volatile private var peerConnection: PeerConnection? = null
    @Volatile private var dataChannel: DataChannel? = null
    @Volatile private var gameReliableChannel: DataChannel? = null
    @Volatile private var gameUnreliableChannel: DataChannel? = null
    @Volatile private var closedByUs = false
    // Scope signaling retries to this connection. A duplicate from a second relay must not replace it.
    @Volatile var incomingOffer: String? = null
        private set
    @Volatile var localAnswer: String? = null
        private set
    // Several relays may deliver the same answer. Only the first successful SDP application owns this attempt.
    private val answerApplying = java.util.concurrent.atomic.AtomicBoolean(false)
    private val iceChanges = java.util.concurrent.atomic.AtomicLong()
    private val peerGeneration = java.util.concurrent.atomic.AtomicLong()
    private val closeReported = java.util.concurrent.atomic.AtomicBoolean(false)
    private val iceGatherLock = Any()
    private var iceGatherContinuation: Pair<Long, kotlinx.coroutines.CancellableContinuation<Unit>>? = null

    /** What the last offer or answer contained and how ICE ended up; used only to explain failures. */
    @Volatile var lastCandidates: com.duochat.app.data.CandidateCounts? = null
        private set
    @Volatile var iceState: String? = null
        private set

    @Volatile
    override var isOpen: Boolean = false
        private set

    /** Whether this attempt uses the current ICE settings (do not log or persist these credentials). */
    internal fun matchesIceServers(servers: List<PeerConnection.IceServer>, relayOnly: Boolean): Boolean =
        forceRelay == relayOnly && iceServers.size == servers.size && iceServers.zip(servers).all { (old, new) ->
            old.urls == new.urls && old.username == new.username && old.password == new.password
        }

    suspend fun createOffer(): String {
        close()
        closedByUs = false
        val pc = createPeerConnection()
        val init = DataChannel.Init().apply { ordered = true }
        synchronized(this) {
            stillOurs(pc)
            val channel = pc.createDataChannel("duochat", init)
            bindChannel(channel)
        }
        val offer = pc.createOfferSuspending()
        stillOurs(pc)
        pc.setLocalDescriptionSuspending(offer)
        stillOurs(pc)
        val gathered = waitForIceGathering(pc)
        stillOurs(pc)
        return localSdp(pc, "Failed to create a connection offer.").also {
            lastCandidates = com.duochat.app.data.countSdpCandidates(it)
            if (!gathered) logIceGatherTimeout(lastCandidates)
        }
    }

    suspend fun acceptOffer(offerSdp: String): String {
        close()
        closedByUs = false
        incomingOffer = offerSdp
        val pc = createPeerConnection()
        pc.setRemoteDescriptionSuspending(
            SessionDescription(SessionDescription.Type.OFFER, offerSdp),
        )
        stillOurs(pc)
        val answer = pc.createAnswerSuspending()
        stillOurs(pc)
        pc.setLocalDescriptionSuspending(answer)
        stillOurs(pc)
        val gathered = waitForIceGathering(pc)
        stillOurs(pc)
        return localSdp(pc, "Failed to create a connection answer.").also {
            if (!closedByUs && !isOpen) localAnswer = it
            lastCandidates = com.duochat.app.data.countSdpCandidates(it)
            if (!gathered) logIceGatherTimeout(lastCandidates)
        }
    }

    /**
     * Each WebRTC step waits, and close() may free the connection meanwhile (a second offer, the network changing). Touching
     * a freed connection crashes in native code, so stop the attempt instead; callers drop a failed attempt.
     */
    private fun stillOurs(pc: PeerConnection) {
        if (closedByUs || peerConnection !== pc) throw kotlinx.coroutines.CancellationException("The connection was closed.")
    }

    private fun localSdp(pc: PeerConnection, error: String): String = synchronized(this) {
        stillOurs(pc)
        pc.localDescription?.description ?: throw IllegalStateException(error)
    }

    suspend fun applyAnswer(answerSdp: String): Boolean {
        val pc = peerConnection ?: throw IllegalStateException("No pending connection offer.")
        if (!answerApplying.compareAndSet(false, true)) return false
        try {
            pc.setRemoteDescriptionSuspending(
                SessionDescription(SessionDescription.Type.ANSWER, answerSdp),
            )
            stillOurs(pc)
            return true
        } catch (error: Throwable) {
            // A failed application may be retried, but not after the transport was replaced.
            if (peerConnection === pc) answerApplying.set(false)
            throw error
        }
    }

    /**
     * Linked play: add the two binary game channels to the *live* connection
     * and offer again. The chat channel, ICE and the peer are untouched; the
     * new description goes to the friend through the existing signaling.
     */
    suspend fun beginGameRenegotiation(): String {
        val pc = peerConnection ?: throw IllegalStateException("No live connection to add game channels to.")
        synchronized(this) {
            stillOurs(pc)
            fun needsChannel(channel: DataChannel?): Boolean =
                channel == null || channel.state() == DataChannel.State.CLOSED || channel.state() == DataChannel.State.CLOSING
            if (needsChannel(gameReliableChannel)) {
                val init = DataChannel.Init().apply { ordered = true }
                bindGameChannel(pc.createDataChannel(GAME_CHANNEL_RELIABLE, init), true)
            }
            if (needsChannel(gameUnreliableChannel)) {
                val init = DataChannel.Init().apply { ordered = false; maxRetransmits = 0 }
                bindGameChannel(pc.createDataChannel(GAME_CHANNEL_UNRELIABLE, init), false)
            }
        }
        stillOurs(pc)
        val offer = pc.createOfferSuspending()
        stillOurs(pc)
        pc.setLocalDescriptionSuspending(offer)
        stillOurs(pc)
        waitForIceGathering(pc)
        stillOurs(pc)
        return localSdp(pc, "Failed to create a game renegotiation offer.")
    }

    /** Linked play, answering side: take the friend's renegotiation offer on the live connection. */
    suspend fun acceptGameRenegotiation(offerSdp: String): String {
        val pc = peerConnection ?: throw IllegalStateException("No live connection to renegotiate.")
        pc.setRemoteDescriptionSuspending(
            SessionDescription(SessionDescription.Type.OFFER, offerSdp),
        )
        stillOurs(pc)
        val answer = pc.createAnswerSuspending()
        stillOurs(pc)
        pc.setLocalDescriptionSuspending(answer)
        stillOurs(pc)
        waitForIceGathering(pc)
        stillOurs(pc)
        return localSdp(pc, "Failed to create a game renegotiation answer.")
    }

    /** Linked play, offering side: apply the renegotiation answer. */
    suspend fun applyGameAnswer(answerSdp: String) {
        val pc = peerConnection ?: throw IllegalStateException("No live connection to renegotiate.")
        pc.setRemoteDescriptionSuspending(
            SessionDescription(SessionDescription.Type.ANSWER, answerSdp),
        )
        stillOurs(pc)
    }

    /**
     * Waits while the channel's buffer is full. A slow connection is not an error: the wait only gives up (and the link
     * closes) when the buffer has not gone down at all for a minute.
     */
    override suspend fun awaitWritable(): Boolean {
        val channel = dataChannel ?: return false
        var lastLevel = Long.MAX_VALUE
        var pollMs = 15L
        var lastProgressAt = android.os.SystemClock.elapsedRealtime()
        while (true) {
            // Detach under the same lock in close(), before disposing native resources.
            val level = synchronized(this) {
                if (!isOpen || dataChannel !== channel) return false
                channel.bufferedAmount()
            }
            if (level <= HIGH_WATER_BYTES) return true
            val now = android.os.SystemClock.elapsedRealtime()
            if (level < lastLevel) {
                lastProgressAt = now
                pollMs = 15L
            } else {
                // Avoid waking 66 times per second while the network is stalled.
                pollMs = minOf(250L, pollMs * 2)
            }
            lastLevel = level
            if (now - lastProgressAt > STALL_LIMIT_MS) return false
            kotlinx.coroutines.delay(pollMs)
        }
    }

    @Synchronized
    override fun sendJson(value: String): Boolean {
        val channel = dataChannel ?: return false
        if (!isOpen || channel.state() != DataChannel.State.OPEN) return false
        return try {
            channel.send(
                DataChannel.Buffer(
                    ByteBuffer.wrap(value.toByteArray(Charsets.UTF_8)),
                    false,
                ),
            )
        } catch (error: Exception) {
            handlers.onError("Direct send failed: ${error.message}")
            false
        }
    }

    /**
     * Send one binary game frame. False means it could not be taken (channel
     * missing/closed, or a reliable frame behind a full buffer); a dropped
     * stale *unreliable* frame still returns true, by contract with the engine.
     */
    @Synchronized
    fun sendGame(data: ByteArray, reliable: Boolean): Boolean {
        val channel = (if (reliable) gameReliableChannel else gameUnreliableChannel) ?: return false
        if (channel.state() != DataChannel.State.OPEN) return false
        if (!reliable && channel.bufferedAmount() > GAME_UNRELIABLE_HIGH_WATER) return true
        if (reliable && channel.bufferedAmount() > GAME_RELIABLE_HIGH_WATER) return false
        return try {
            channel.send(DataChannel.Buffer(ByteBuffer.wrap(data), true))
        } catch (error: Exception) {
            handlers.onError("Direct game send failed: ${error.message}")
            false
        }
    }

    @Synchronized
    fun isGameOpen(reliable: Boolean): Boolean =
        (if (reliable) gameReliableChannel else gameUnreliableChannel)?.state() == DataChannel.State.OPEN

    /** Close just the game channels (the chat channel stays up). */
    fun closeGameChannels() {
        val detached = synchronized(this) {
            val list = listOfNotNull(gameReliableChannel, gameUnreliableChannel)
            gameReliableChannel = null
            gameUnreliableChannel = null
            list
        }
        detached.forEach { channel ->
            try {
                channel.unregisterObserver()
                channel.close()
                channel.dispose()
            } catch (_: Exception) {
                // Ignore double-close.
            }
        }
    }

    /**
     * Reads the nominated ICE candidate pair and classifies it. Returns null if
     * stats are not available yet. Never inferred from configuration.
     */
    override suspend fun connectionPath(): ConnectionPath? {
        val pc = peerConnection ?: return null
        val report = withTimeoutOrNull(3_000) {
            suspendCancellableCoroutine<RTCStatsReport?> { continuation ->
                synchronized(this@WebRtcTransport) {
                    if (closedByUs || peerConnection !== pc) continuation.resume(null)
                    else pc.getStats { result -> if (continuation.isActive) continuation.resume(result) }
                }
            }
        } ?: return null
        val stats = report.statsMap
        val selectedId = stats.values.firstOrNull { it.type == "transport" }
            ?.members?.get("selectedCandidatePairId") as? String
        val pair = stats[selectedId]
            ?: stats.values.firstOrNull {
                it.type == "candidate-pair" &&
                    it.members["state"] == "succeeded" &&
                    it.members["nominated"] == true
            }
            ?: return null
        val local = stats[pair.members["localCandidateId"] as? String]
            ?.members?.get("candidateType") as? String
        val remote = stats[pair.members["remoteCandidateId"] as? String]
            ?.members?.get("candidateType") as? String
        return classifyConnectionPath(local, remote)
    }

    override fun close() {
        val (detachedResources, gather) = synchronized(this) {
            closedByUs = true
            peerGeneration.incrementAndGet()
            incomingOffer = null
            localAnswer = null
            answerApplying.set(false)
            isOpen = false
            iceChanges.incrementAndGet()
            iceState = null
            // Taken under the lock so two close() calls at once can't both free it.
            Triple(
                dataChannel.also { dataChannel = null },
                peerConnection.also { peerConnection = null },
                listOfNotNull(
                    gameReliableChannel.also { gameReliableChannel = null },
                    gameUnreliableChannel.also { gameUnreliableChannel = null },
                ),
            ) to synchronized(iceGatherLock) {
                iceGatherContinuation.also { iceGatherContinuation = null }
            }
        }
        val (detached, detachedPc, detachedGame) = detachedResources
        gather?.second?.cancel()
        detached?.let { channel ->
            try {
                channel.unregisterObserver()
                channel.close()
                channel.dispose()
            } catch (_: Exception) {
                // Ignore double-close.
            }
        }
        detachedGame.forEach { channel ->
            try {
                channel.unregisterObserver()
                channel.close()
                channel.dispose()
            } catch (_: Exception) {
                // Ignore double-close.
            }
        }
        detachedPc?.let { pc ->
            try {
                pc.close()
                pc.dispose()
            } catch (_: Exception) {
                // Ignore double-close.
            }
        }
    }

    private fun createPeerConnection(): PeerConnection {
        val configuration = PeerConnection.RTCConfiguration(iceServers).apply {
            sdpSemantics = PeerConnection.SdpSemantics.UNIFIED_PLAN
            if (forceRelay) iceTransportsType = PeerConnection.IceTransportsType.RELAY
        }
        val generation = peerGeneration.incrementAndGet()
        closeReported.set(false)
        fun current() = !closedByUs && peerGeneration.get() == generation
        val pc = PeerConnectionFactoryHolder.factory(context).createPeerConnection(
            configuration,
            object : PeerConnection.Observer {
                override fun onSignalingChange(state: PeerConnection.SignalingState?) = Unit

                override fun onIceConnectionChange(state: PeerConnection.IceConnectionState?) {
                    if (!current() || state == null || iceState == state.name.lowercase()) return
                    val change = iceChanges.incrementAndGet()
                    iceState = state.name.lowercase()
                    // The network under the link went away (Wi-Fi <-> mobile, out of range). A blip comes back within a
                    // few seconds; if it has not, close now so the engine dials again over what is there, instead of
                    // waiting out the 14 s silence that would otherwise end it.
                    if (state == PeerConnection.IceConnectionState.FAILED) {
                        mainHandler.post { if (current() && iceChanges.get() == change) reportClose(generation) }
                    } else if (state == PeerConnection.IceConnectionState.DISCONNECTED) {
                        mainHandler.postDelayed({
                            if (current() && iceChanges.get() == change && iceState == "disconnected") reportClose(generation)
                        }, DISCONNECTED_GRACE_MS)
                    }
                }

                override fun onIceConnectionReceivingChange(receiving: Boolean) = Unit

                override fun onIceGatheringChange(state: PeerConnection.IceGatheringState?) {
                    if (state == PeerConnection.IceGatheringState.COMPLETE) {
                        finishIceGathering(generation)
                    }
                }

                override fun onIceCandidate(candidate: IceCandidate?) {
                    if (candidate == null) {
                        finishIceGathering(generation)
                    }
                }

                override fun onIceCandidatesRemoved(candidates: Array<out IceCandidate>?) = Unit

                override fun onAddStream(stream: MediaStream?) = Unit

                override fun onRemoveStream(stream: MediaStream?) = Unit

                override fun onDataChannel(channel: DataChannel?) {
                    val ch = channel ?: return
                    if (!current()) {
                        disposeChannelLater(ch)
                        return
                    }
                    // Demultiplex by label: chat keeps its exact old behaviour,
                    // game channels report separately, anything else is not ours.
                    synchronized(this@WebRtcTransport) {
                        if (!current()) { disposeChannelLater(ch); return }
                        when (ch.label()) {
                            GAME_CHANNEL_RELIABLE -> bindGameChannel(ch, true)
                            GAME_CHANNEL_UNRELIABLE -> bindGameChannel(ch, false)
                            "duochat" -> bindChannel(ch)
                            else -> disposeChannelLater(ch)
                        }
                    }
                }

                override fun onRenegotiationNeeded() = Unit

                override fun onAddTrack(receiver: RtpReceiver?, streams: Array<out MediaStream>?) = Unit

                override fun onConnectionChange(newState: PeerConnection.PeerConnectionState?) {
                    if (
                        (newState == PeerConnection.PeerConnectionState.FAILED ||
                            newState == PeerConnection.PeerConnectionState.CLOSED) &&
                        current()
                    ) {
                        mainHandler.post { if (current()) reportClose(generation) }
                    }
                }
            },
        ) ?: throw IllegalStateException("Could not create a peer connection.")
        synchronized(this) {
            if (!current()) {
                mainHandler.post { runCatching { pc.close() }; runCatching { pc.dispose() } }
                throw kotlinx.coroutines.CancellationException("The connection was closed.")
            }
            peerConnection = pc
        }
        return pc
    }

    private fun reportClose(generation: Long) {
        if (!closedByUs && peerGeneration.get() == generation && closeReported.compareAndSet(false, true)) {
            handlers.onClose()
        }
    }

    // WebRTC may still be executing its native observer callback. Release obsolete
    // channels on the main queue, rather than disposing them within that callback.
    private fun disposeChannelLater(channel: DataChannel, registered: Boolean = false) {
        mainHandler.post {
            if (registered) runCatching { channel.unregisterObserver() }
            runCatching { channel.close() }
            runCatching { channel.dispose() }
        }
    }

    @Synchronized
    private fun bindChannel(channel: DataChannel) {
        if (closedByUs) {
            disposeChannelLater(channel)
            return
        }
        if (dataChannel === channel) return
        dataChannel?.let { disposeChannelLater(it, registered = true) }
        dataChannel = channel
        isOpen = false
        val opened = java.util.concurrent.atomic.AtomicBoolean(false)
        val generation = peerGeneration.get()
        val observer = object : DataChannel.Observer {
            override fun onBufferedAmountChange(previousAmount: Long) = Unit

            override fun onStateChange() {
                if (dataChannel !== channel || closedByUs) return
                when (channel.state()) {
                    DataChannel.State.OPEN -> {
                        if (!opened.compareAndSet(false, true)) return
                        isOpen = true
                        localAnswer = null
                        mainHandler.post { if (dataChannel === channel && isOpen) handlers.onOpen() }
                    }

                    DataChannel.State.CLOSED -> {
                        isOpen = false
                        if (!closedByUs) mainHandler.post { if (dataChannel === channel) reportClose(generation) }
                    }

                    else -> Unit
                }
            }

            override fun onMessage(buffer: DataChannel.Buffer) {
                if (buffer.binary || dataChannel !== channel || closedByUs) return
                val data = buffer.data
                val bytes = ByteArray(data.remaining())
                data.get(bytes)
                val text = String(bytes, Charsets.UTF_8)
                mainHandler.post { if (dataChannel === channel) handlers.onFrame(text) }
            }
        }
        channel.registerObserver(observer)
        // A remote channel may already be open by the time the observer is installed.
        // Do not wait forever for a state transition that has already happened.
        observer.onStateChange()
    }

    @Synchronized
    private fun bindGameChannel(channel: DataChannel, reliable: Boolean) {
        if (closedByUs) {
            disposeChannelLater(channel)
            return
        }
        val previous = if (reliable) gameReliableChannel else gameUnreliableChannel
        if (previous === channel) return
        previous?.let { disposeChannelLater(it, registered = true) }
        if (reliable) gameReliableChannel = channel else gameUnreliableChannel = channel
        fun current() = if (reliable) gameReliableChannel else gameUnreliableChannel
        val opened = java.util.concurrent.atomic.AtomicBoolean(false)
        val closed = java.util.concurrent.atomic.AtomicBoolean(false)
        val observer = object : DataChannel.Observer {
                override fun onBufferedAmountChange(previousAmount: Long) = Unit

                override fun onStateChange() {
                    if (current() !== channel || closedByUs) return
                    when (channel.state()) {
                        DataChannel.State.OPEN -> if (opened.compareAndSet(false, true)) mainHandler.post {
                            if (current() === channel && !closedByUs) handlers.onGameChannelOpen(reliable)
                        }

                        DataChannel.State.CLOSED -> if (closed.compareAndSet(false, true)) mainHandler.post {
                            if (current() === channel && !closedByUs) handlers.onGameChannelClosed(reliable)
                        }

                        else -> Unit
                    }
                }

                override fun onMessage(buffer: DataChannel.Buffer) {
                    if (!buffer.binary) return
                    val data = buffer.data
                    val bytes = ByteArray(data.remaining())
                    data.get(bytes)
                    mainHandler.post { if (current() === channel) handlers.onGameFrame(reliable, bytes) }
                }
            }
        channel.registerObserver(observer)
        observer.onStateChange()
    }

    private suspend fun waitForIceGathering(pc: PeerConnection): Boolean {
        if (synchronized(this) {
                stillOurs(pc)
                pc.iceGatheringState() == PeerConnection.IceGatheringState.COMPLETE
            }) return true
        return withTimeoutOrNull(ICE_GATHER_TIMEOUT_MS) {
            suspendCancellableCoroutine<Unit> { continuation ->
                synchronized(this@WebRtcTransport) {
                    if (closedByUs || peerConnection !== pc) {
                        continuation.cancel()
                        return@suspendCancellableCoroutine
                    }
                    val generation = peerGeneration.get()
                    synchronized(iceGatherLock) { iceGatherContinuation = generation to continuation }
                    continuation.invokeOnCancellation {
                        synchronized(iceGatherLock) {
                            if (iceGatherContinuation?.second === continuation) iceGatherContinuation = null
                        }
                    }
                    // Gathering may finish between the first state check and installing the continuation.
                    if (pc.iceGatheringState() == PeerConnection.IceGatheringState.COMPLETE) finishIceGathering(generation)
                }
            }
            true
        } ?: false
    }

    private fun finishIceGathering(generation: Long) {
        val continuation = synchronized(iceGatherLock) {
            if (iceGatherContinuation?.first != generation) null
            else iceGatherContinuation?.second.also { iceGatherContinuation = null }
        }
        if (continuation?.isActive == true) continuation.resume(Unit)
    }

    private fun logIceGatherTimeout(candidates: com.duochat.app.data.CandidateCounts?) {
        com.duochat.app.engine.Diag.log(
            "link",
            "ICE candidate gathering timed out",
            candidates?.let { "host=${it.host} srflx=${it.srflx} relay=${it.relay}" } ?: "no local description",
        )
    }

    /** SDP callbacks may never arrive when the native connection is closed mid-negotiation.
     * Keep JNI initiation under the detach lock, but never hold that lock while awaiting a callback. */
    private suspend fun <T : Any> PeerConnection.sdpCall(
        start: (kotlinx.coroutines.CancellableContinuation<T>) -> Unit,
    ): T = withTimeoutOrNull(SDP_CALLBACK_TIMEOUT_MS) {
        suspendCancellableCoroutine<T> { continuation ->
            synchronized(this@WebRtcTransport) {
                stillOurs(this@sdpCall)
                start(continuation)
            }
        }
    } ?: throw IllegalStateException("Connection negotiation timed out.")

    private suspend fun PeerConnection.createOfferSuspending(): SessionDescription =
        sdpCall { continuation ->
            createOffer(
                object : SdpObserver {
                    override fun onCreateSuccess(sdp: SessionDescription?) {
                        if (sdp != null && continuation.isActive) continuation.resume(sdp)
                        else if (continuation.isActive) {
                            continuation.resumeWithException(
                                IllegalStateException("Failed to create a connection offer."),
                            )
                        }
                    }

                    override fun onCreateFailure(error: String?) {
                        if (continuation.isActive) {
                            continuation.resumeWithException(
                                IllegalStateException(error ?: "Offer creation failed."),
                            )
                        }
                    }

                    override fun onSetSuccess() = Unit
                    override fun onSetFailure(error: String?) = Unit
                },
                MediaConstraints(),
            )
        }

    private suspend fun PeerConnection.createAnswerSuspending(): SessionDescription =
        sdpCall { continuation ->
            createAnswer(
                object : SdpObserver {
                    override fun onCreateSuccess(sdp: SessionDescription?) {
                        if (sdp != null && continuation.isActive) continuation.resume(sdp)
                        else if (continuation.isActive) {
                            continuation.resumeWithException(
                                IllegalStateException("Failed to create a connection answer."),
                            )
                        }
                    }

                    override fun onCreateFailure(error: String?) {
                        if (continuation.isActive) {
                            continuation.resumeWithException(
                                IllegalStateException(error ?: "Answer creation failed."),
                            )
                        }
                    }

                    override fun onSetSuccess() = Unit
                    override fun onSetFailure(error: String?) = Unit
                },
                MediaConstraints(),
            )
        }

    private suspend fun PeerConnection.setLocalDescriptionSuspending(
        description: SessionDescription,
    ) = sdpCall<Unit> { continuation ->
        setLocalDescription(
            object : SdpObserver {
                override fun onCreateSuccess(sdp: SessionDescription?) = Unit
                override fun onCreateFailure(error: String?) = Unit
                override fun onSetSuccess() {
                    if (continuation.isActive) continuation.resume(Unit)
                }

                override fun onSetFailure(error: String?) {
                    if (continuation.isActive) {
                        continuation.resumeWithException(
                            IllegalStateException(error ?: "Could not apply the local description."),
                        )
                    }
                }
            },
            description,
        )
    }

    private suspend fun PeerConnection.setRemoteDescriptionSuspending(
        description: SessionDescription,
    ) = sdpCall<Unit> { continuation ->
        setRemoteDescription(
            object : SdpObserver {
                override fun onCreateSuccess(sdp: SessionDescription?) = Unit
                override fun onCreateFailure(error: String?) = Unit
                override fun onSetSuccess() {
                    if (continuation.isActive) continuation.resume(Unit)
                }

                override fun onSetFailure(error: String?) {
                    if (continuation.isActive) {
                        continuation.resumeWithException(
                            IllegalStateException(error ?: "Could not apply the remote description."),
                        )
                    }
                }
            },
            description,
        )
    }
}

private object PeerConnectionFactoryHolder {
    @Volatile
    private var peerConnectionFactory: PeerConnectionFactory? = null

    fun factory(context: Context): PeerConnectionFactory = peerConnectionFactory ?: synchronized(this) {
        peerConnectionFactory ?: run {
            PeerConnectionFactory.initialize(
                PeerConnectionFactory.InitializationOptions.builder(context.applicationContext)
                    .createInitializationOptions(),
            )
            PeerConnectionFactory.builder().createPeerConnectionFactory().also { peerConnectionFactory = it }
        }
    }
}

/** The reliable binary game channel added by renegotiation (linked play). */
private const val GAME_CHANNEL_RELIABLE = "duochat-game"
/** The unordered, no-retransmit game channel for snapshots and inputs. */
private const val GAME_CHANNEL_UNRELIABLE = "duochat-game-unrel"
// An unreliable frame behind more buffer than this is stale before it sends:
// dropping it (still "taken") beats queueing a snapshot nobody can use.
private const val GAME_UNRELIABLE_HIGH_WATER = 256_000L
// A reliable frame is never dropped silently: past this the caller takes the
// channel down and reopens it with a resync instead.
private const val GAME_RELIABLE_HIGH_WATER = 1_000_000L

/** How long a link may stay ICE-disconnected before it is given up (a short blip recovers well within this). */
private const val DISCONNECTED_GRACE_MS = 4_000L
/** Give STUN and TURN allocations enough time to finish before sending a non-trickle SDP offer or answer. */
private const val ICE_GATHER_TIMEOUT_MS = 12_000L
private const val SDP_CALLBACK_TIMEOUT_MS = 15_000L
private const val HIGH_WATER_BYTES = 1_000_000L
private const val STALL_LIMIT_MS = 60_000L
