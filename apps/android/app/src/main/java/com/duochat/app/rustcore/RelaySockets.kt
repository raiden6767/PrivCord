package com.duochat.app.rustcore

import com.duochat.app.data.NetworkConfig
import com.duochat.app.data.SignalingConfig
import com.duochat.app.data.TransportMode
import com.duochat.app.signaling.FOREGROUND_PING_SECONDS
import com.duochat.app.signaling.SignalingStatus
import com.duochat.app.signaling.newSignalingClient
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import uniffi.privcord_ffi.RelayStatus
import uniffi.privcord_ffi.SignalingClient
import uniffi.privcord_ffi.SignalingNews
import uniffi.privcord_ffi.SignalingStep
import uniffi.privcord_ffi.SocketAction
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger

/**
 * The relay connections of this phone. **All the logic is Rust** (`SignalingClient`, the engine's `SignalingMux`, the same
 * code Windows runs): one connection per relay for every mailbox, subscriptions, catching up after a drop, reconnect
 * backoff, one copy of each blob, one answer per publish. This class only opens OkHttp WebSockets, tells Rust what happened
 * on them, and does what Rust asks (connect, send, close). OkHttp pings and closes a socket that stops answering by itself.
 */
internal class RelaySockets(
    private val scope: CoroutineScope,
    private val network: () -> NetworkConfig,
    /** A blob arrived for a mailbox (still encoded): hand it to the engine. */
    private val deliver: (mailbox: String, blob: String) -> Unit,
    /** The relays' state changed (online or not): refresh what the screen shows. */
    private val changed: () -> Unit,
    /** Seconds between pings, given how long no blob has arrived (see `pingSecondsFor`). */
    private val pingSeconds: (quietMs: Long) -> Int = { FOREGROUND_PING_SECONDS },
    private val privateRelay: PrivateRelayConnection? = null,
) {
    // A random mailbox starts the scoped socket before the private engine subscribes to its own.
    private val privateProbeMailbox = privateRelay?.let { java.util.UUID.randomUUID().toString().replace("-", "") }
    /** The ping interval each open socket was started with (a socket keeps it for its whole life). */
    private val pingApplied = ConcurrentHashMap<String, Int>()
    @Volatile private var lastBlobAt = android.os.SystemClock.elapsedRealtime()
    @Volatile private var rust: SignalingClient? = null
    @Volatile private var http: OkHttpClient? = null
    @Volatile private var privateTor: Boolean? = null
    private val sockets = ConcurrentHashMap<String, WebSocket>()

    /** Bumped each time a socket is opened or closed on purpose, so a late callback from an old socket is ignored. */
    private val generation = ConcurrentHashMap<String, AtomicInteger>()
    private val mailboxes = LinkedHashSet<String>()
    private val waiting = ArrayList<RelayPublication>()
    private val inFlight = ConcurrentHashMap<String, RelayPublication>()
    private var ticker: Job? = null
    private var tickAt: Long? = null
    private var clockWall = System.currentTimeMillis()
    private var clockElapsed = android.os.SystemClock.elapsedRealtime()
    private var clockMovedBack = false
    private var networkUp = true
    @Volatile private var lastStatus = RelayStatus.IDLE
    @Volatile private var stopped = false

    private fun now() = System.currentTimeMillis()
    private fun elapsed() = android.os.SystemClock.elapsedRealtime()

    private fun observeClock(wall: Long, at: Long) {
        clockMovedBack = clockMovedBack || relayClockMovedBack(clockWall, clockElapsed, wall, at)
        clockWall = wall
        clockElapsed = at
    }

    private fun configured(cfg: NetworkConfig = network()): Boolean =
        if (privateRelay != null) cfg.transportMode == TransportMode.PRIVATE_NETWORK
        else cfg.transportMode.allowsInternet && cfg.signaling.isNotEmpty()

    private fun privateRouteCurrent(): Boolean {
        val cfg = network()
        return !stopped && configured(cfg) && privateTor == cfg.torMode
    }

    /** (Re)build the Rust client from the current settings and listen on every mailbox again. */
    @Synchronized
    private fun rebuild() {
        val cfg = network()
        val privateNetwork = cfg.transportMode == TransportMode.PRIVATE_NETWORK
        closeEverything(cancelSockets = privateNetwork)
        if (privateNetwork != (privateRelay != null)) {
            waiting.clear()
        } else {
            waiting.addAll(inFlight.values)
        }
        inFlight.clear()
        setStatus(RelayStatus.IDLE)
        if (!configured(cfg) || !configured() || !networkUp) return
        val nostr = if (privateRelay == null) cfg.signaling.filterIsInstance<SignalingConfig.Nostr>().flatMap { it.relays }
            else emptyList()
        val relays = privateRelay?.let { listOf(it.socketUrl) }
            ?: cfg.signaling.filterIsInstance<SignalingConfig.Relay>().map { it.url }
        privateTor = privateRelay?.let { cfg.torMode }
        http = privateRelay?.client(cfg.torMode) {
            privateRouteCurrent() && privateTor == cfg.torMode
        } ?: newSignalingClient(cfg.torMode)
        val client = SignalingClient(nostr, relays, true)
        rust = client
        privateProbeMailbox?.let { apply(client, client.subscribe(it, now())) }
        for (m in mailboxes.toList()) apply(client, client.subscribe(m, now()))
    }

    private fun closeEverything(cancelSockets: Boolean = false) {
        ticker?.cancel()
        ticker = null
        tickAt = null
        val old = rust
        rust = null
        privateTor = null
        if (!cancelSockets && old != null) runCatching { apply(old, old.stop()) }
        for ((url, ws) in sockets.entries.toList()) {
            generation.getOrPut(url) { AtomicInteger() }.incrementAndGet()
            sockets.remove(url)
            runCatching { ws.cancel() }
        }
        if (privateRelay != null) {
            http?.dispatcher?.cancelAll()
            http?.connectionPool?.evictAll()
            http = null
        }
        runCatching { old?.close() }
        http?.connectionPool?.evictAll()
        http = null
        pingApplied.clear()
    }

    /** All callers hold the socket lock. Open sockets with nothing pending need no timer. */
    private fun scheduleTick(client: SignalingClient) {
        if (rust !== client) return
        val online = client.status() == RelayStatus.ONLINE
        // Rust dates its relay protocol in wall-clock time. Local send/retry expiry is elapsed time:
        // changing the phone clock must not keep a publication in the bounded queue indefinitely.
        val wall = now()
        val elapsedAt = elapsed()
        observeClock(wall, elapsedAt)
        val publication = listOfNotNull(
            waiting.minOfOrNull { if (online) minOf(it.retryAt, it.until) else it.until },
            inFlight.values.minOfOrNull { it.until },
        ).minOrNull()
        val next = if (clockMovedBack) elapsedAt else relayWakeAt(elapsedAt, wall, client.nextTickAt(), publication)
        if (next == tickAt) return
        ticker?.cancel()
        tickAt = next
        ticker = next?.let { deadline ->
            scope.launch(Dispatchers.IO) {
                delay((deadline - elapsed()).coerceAtLeast(1L))
                synchronized(this@RelaySockets) {
                    if (!isActive || rust !== client || tickAt != deadline) return@synchronized
                    ticker = null
                    tickAt = null
                    val currentWall = now()
                    observeClock(currentWall, elapsed())
                    if (clockMovedBack) {
                        clockMovedBack = false
                        // Existing protocol deadlines use wall time. Reconcile active sockets (without
                        // clearing explicit relay refusal delays) rather than waiting hours after a rollback.
                        apply(client, client.suspectAll(currentWall))
                    } else {
                        apply(client, client.tick(currentWall))
                    }
                    flush(client)
                }
            }
        }
    }

    @Synchronized
    fun subscribe(mailbox: String): Boolean {
        if (stopped || !configured()) return false
        if (!mailboxes.add(mailbox) && rust != null) return true
        if (!networkUp) return true
        val client = rust ?: run {
            rebuild()
            return rust != null
        }
        apply(client, client.subscribe(mailbox, now()))
        return true
    }

    @Synchronized
    fun unsubscribe(mailbox: String) {
        mailboxes.remove(mailbox)
        rust?.let { apply(it, it.unsubscribe(mailbox)) }
    }

    /** The settings changed (relays, Tor): start again on the new ones for every mailbox. */
    @Synchronized
    fun reconfigure() {
        if (stopped) return
        rebuild()
    }

    /** The phone moved to another network or woke up: every connection is suspect, so replace them all now. */
    @Synchronized
    fun networkChanged(available: Boolean) {
        if (stopped) return
        if (networkUp != available) {
            networkUp = available
            rebuild()
            return
        }
        val client = rust ?: return
        apply(client, client.suspectAll(now()))
    }

    /**
     * The app opened or closed, the network changed kind, or the relays have been quiet a long while: replace the sockets
     * when they should ping slower, or when the app opened and they should ping fast again. Never otherwise, so a message
     * after a quiet hour does not cause a reconnect.
     */
    @Synchronized
    fun pingPolicyChanged(forceFaster: Boolean = false) {
        val client = rust ?: return
        if (stopped) return
        val want = pingSeconds(elapsed() - lastBlobAt)
        val stale = sockets.keys.mapNotNull { pingApplied[it] }.any { want > it || ((forceFaster || want == FOREGROUND_PING_SECONDS) && it > want) }
        if (stale) apply(client, client.suspectAll(now()))
    }

    /** Publish. `false` when there is nothing to publish through (so the engine can hand it to mutual friends instead). */
    @Synchronized
    fun put(mailbox: String, blob: String, live: Boolean, ttlSec: Int): Boolean {
        if (!configured() || (privateRelay != null && !privateRouteCurrent())) return false
        val client = rust ?: return false
        val at = elapsed()
        waiting.removeAll { it.until <= at }
        inFlight.entries.removeAll { it.value.until <= at }
        if (waiting.size + inFlight.size >= MAX_PENDING) return false
        if (client.status() == RelayStatus.ERROR || client.status() == RelayStatus.IDLE) return false
        waiting.add(RelayPublication(mailbox, blob, live, ttlSec, elapsed() + PUT_WAIT_MS))
        flush(client)
        return true
    }

    fun status(): SignalingStatus = when (lastStatus) {
        RelayStatus.ONLINE -> SignalingStatus.ONLINE
        RelayStatus.CONNECTING -> SignalingStatus.CONNECTING
        RelayStatus.ERROR -> SignalingStatus.ERROR
        else -> SignalingStatus.IDLE
    }

    /** For "could not find that invite": how many relays answer right now. */
    @Synchronized
    fun describe(): String {
        if (stopped) return "connection service stopped"
        if (!configured()) return "no relay configured"
        val client = rust ?: return "connection service starting"
        val open = client.openLinks()
        val total = if (privateRelay != null) 1
            else network().signaling.sumOf { if (it is SignalingConfig.Nostr) it.relays.size else 1 }
        return "$open of $total relays connected"
    }

    fun mailboxList(): List<String> = synchronized(this) { mailboxes.toList() }

    @Synchronized
    fun stop() {
        stopped = true
        closeEverything(cancelSockets = privateRelay != null)
        mailboxes.clear()
        waiting.clear()
        inFlight.clear()
        setStatus(RelayStatus.IDLE)
    }

    /** Sends what is waiting, once a relay is online. */
    private fun flush(client: SignalingClient) {
        val at = elapsed()
        waiting.removeAll { it.until <= at }
        inFlight.entries.removeAll { it.value.until <= at }
        if (client.status() == RelayStatus.ONLINE) {
            val due = waiting.filter { it.retryAt <= at }
            waiting.removeAll(due.toSet())
            for (p in due) {
                inFlight[p.id] = p
                runCatching { client.put(p.mailbox, p.blob, p.live, p.ttlSec.toUInt(), p.id, now()) }
                    .onSuccess { apply(client, it) }
                    .onFailure { retry(p.id) }
            }
        }
        scheduleTick(client)
    }

    private fun retry(id: String) {
        inFlight.remove(id)?.scheduleRetry(elapsed())?.let { waiting.add(it) }
    }

    private fun setStatus(status: RelayStatus) {
        if (status != lastStatus) {
            lastStatus = status
            changed()
        }
    }

    /** Does what Rust asked for and passes on what it reported, until nothing more comes back. */
    private fun apply(client: SignalingClient, first: SignalingStep) {
        if (privateRelay != null && (rust !== client || !privateRouteCurrent())) return
        val queue = ArrayDeque<SignalingStep>()
        queue.add(first)
        while (queue.isNotEmpty()) {
            val step = queue.removeFirst()
            for (n in step.news) {
                when (n) {
                    is SignalingNews.Blob -> if (rust === client && n.mailbox != privateProbeMailbox && configured()) {
                        lastBlobAt = elapsed()
                        deliver(n.mailbox, n.blob)
                    }
                    is SignalingNews.PutOk -> inFlight.remove(n.putId)
                    // A relay refused it, or none answered: it goes round again until its time is up.
                    is SignalingNews.PutFailed -> retry(n.putId)
                }
            }
            for (a in step.actions) {
                when (a) {
                    is SocketAction.Connect -> connect(client, a.url, queue)
                    is SocketAction.Send -> {
                        val ok = sockets[a.url]?.send(a.text) == true
                        if (!ok) {
                            generation.getOrPut(a.url) { AtomicInteger() }.incrementAndGet()
                            sockets.remove(a.url)?.cancel()
                            queue.add(client.socketClosed(a.url, now()))
                        }
                    }
                    is SocketAction.Close -> {
                        generation.getOrPut(a.url) { AtomicInteger() }.incrementAndGet()
                        sockets.remove(a.url)?.close(1000, null)
                    }
                    // OkHttp pings by itself (and closes the socket when no pong comes back).
                    is SocketAction.Ping -> Unit
                }
            }
        }
        if (rust === client) {
            setStatus(client.status())
            scheduleTick(client)
        }
    }

    private fun connect(client: SignalingClient, url: String, queue: ArrayDeque<SignalingStep>) {
        val request = try {
            Request.Builder().url(url).build()
        } catch (_: Exception) {
            queue.add(client.socketClosed(url, now()))
            return
        }
        val gen = generation.getOrPut(url) { AtomicInteger() }.incrementAndGet()
        sockets.remove(url)?.cancel()
        val current = {
            generation[url]?.get() == gen && rust === client &&
                if (privateRelay != null) privateRouteCurrent() else configured()
        }
        val seconds = pingSeconds(elapsed() - lastBlobAt)
        pingApplied[url] = seconds
        val transport = http ?: run { pingApplied.remove(url); queue.add(client.socketClosed(url, now())); return }
        val ws = try { transport.newBuilder().pingInterval(seconds.toLong(), java.util.concurrent.TimeUnit.SECONDS).build().newWebSocket(
            request,
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    synchronized(this@RelaySockets) {
                        if (!current() || over) { webSocket.cancel(); return }
                        sockets[url] = webSocket
                        apply(client, client.socketOpened(url, now()))
                        flush(client)
                    }
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    synchronized(this@RelaySockets) {
                        if (current() && !over) apply(client, client.socketMessage(url, text, now()))
                    }
                }

                // A server that closes politely only triggers onClosing; until the app answers, OkHttp stops reading and the
                // link looks open for minutes. Answer, and count the link as gone now.
                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                    webSocket.close(1000, null)
                    ended(webSocket)
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = ended(webSocket)

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) =
                    ended(webSocket, response?.code?.takeIf { it != 101 })

                // A handshake the server answered with a status (login refused, server busy) is waited out for minutes.
                private var over = false

                private fun ended(webSocket: WebSocket, status: Int? = null) {
                    synchronized(this@RelaySockets) {
                        if (over || !current()) return
                        over = true
                        sockets.remove(url, webSocket)
                        pingApplied.remove(url)
                        apply(
                            client,
                            if (status != null) {
                                client.socketRefused(url, status.toUShort(), now())
                            } else {
                                client.socketClosed(url, now())
                            },
                        )
                    }
                }
            },
        ) } catch (_: Exception) {
            pingApplied.remove(url)
            queue.add(client.socketClosed(url, now()))
            return
        }
        sockets.put(url, ws)?.let { old -> if (old !== ws) old.cancel() }
    }

    private companion object {
        const val MAX_PENDING = 256
        const val PUT_WAIT_MS = 30_000L
    }
}
