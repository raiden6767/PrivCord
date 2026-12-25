package com.duochat.app.rustcore

import android.content.Context
import android.net.wifi.WifiManager
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.privcord_ffi.LanPeerDto
import java.io.BufferedReader
import java.io.BufferedWriter
import java.io.InputStreamReader
import java.io.OutputStreamWriter
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.ConcurrentHashMap

/**
 * The account's other devices on the local network, with no internet and no relay (docs/design/syncengine.md step 7).
 * The same as the desktop's `privcord_desktop_host::lan`: every few seconds the engine's beacon goes to the broadcast
 * address; a beacon only devices of the account can read names one of them and its port; the side the engine picks
 * connects over TCP, saying who it is with a fresh beacon of its own; then one frame per line, and the engine
 * authenticates and encrypts the link with both devices' own keys.
 */
class AndroidLan(
    private val app: Context,
    private val scope: CoroutineScope,
    private val beacon: (port: Int) -> String?,
    private val discover: () -> Boolean,
    private val onScreen: () -> Boolean,
    private val expectedPeers: () -> Set<String>,
    private val seen: (beacon: String) -> LanPeerDto?,
    private val onUp: (peer: String) -> Unit,
    private val onFrame: (peer: String, text: String) -> Unit,
    private val onDown: (peer: String) -> Unit,
) {
    private class Connection(val socket: Socket, val writer: BufferedWriter)
    private val connections = ConcurrentHashMap<String, Connection>()
    private val connectionLock = Any()
    private val handshakes = mutableSetOf<Socket>()
    @Volatile private var running = false
    @Volatile private var generation = 0L
    private var server: ServerSocket? = null
    private var udp: DatagramSocket? = null
    private var lock: WifiManager.MulticastLock? = null
    private var discoveryChanged = Channel<Unit>(Channel.CONFLATED)

    fun start() {
        val (listener, socket, turn) = synchronized(connectionLock) {
            if (running) return
            val listener = runCatching { ServerSocket(0) }.getOrNull() ?: return
            // If bind/configuration fails, close the unbound datagram socket too.
            val datagram = runCatching { DatagramSocket(null) }.getOrElse {
                runCatching { listener.close() }
                return
            }
            try {
                datagram.reuseAddress = true
                datagram.broadcast = true
                datagram.bind(InetSocketAddress(BEACON_PORT))
            } catch (_: Exception) {
                runCatching { datagram.close() }
                runCatching { listener.close() }
                return
            }
            server = listener
            udp = datagram
            running = true
            discoveryChanged = Channel(Channel.CONFLATED)
            Triple(listener, datagram, ++generation)
        }
        val port = listener.localPort
        val wake = synchronized(connectionLock) {
            if (!running || generation != turn) return
            discoveryChanged
        }
        fun current() = running && generation == turn
        // Beacons out.
        scope.launch(Dispatchers.IO) {
            val to = InetAddress.getByName("255.255.255.255")
            while (current() && isActive) {
                val hello = if (discover()) beacon(port) else null
                val settled = allLanPeersConnected(expectedPeers(), connections.keys)
                synchronized(connectionLock) {
                    // A lone device has no one to find. Keep the Wi-Fi multicast lock only while LAN sync is usable.
                    if (!current()) return@synchronized
                    if (discover() && hello != null && lock == null) {
                        lock = runCatching {
                            (app.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager)
                                .createMulticastLock("duocord-lan").apply { setReferenceCounted(false); acquire() }
                        }.getOrNull()
                    } else if (hello == null || !discover()) {
                        releaseDiscoveryLock()
                    }
                }
                if (current() && discover()) hello?.toByteArray()?.let { b ->
                    runCatching { socket.send(DatagramPacket(b, b.size, to, BEACON_PORT)) }
                }
                when {
                    !discover() -> wake.receiveCatching().getOrNull() ?: break
                    hello != null && settled -> {
                        // Connected TCP peers don't need a multicast lock. Still listen regularly for returning devices.
                        val changed = withTimeoutOrNull(CONNECTED_WINDOW_MS) { wake.receiveCatching().getOrNull() }
                        synchronized(connectionLock) { if (current()) releaseDiscoveryLock() }
                        if (changed == null) withTimeoutOrNull(IDLE_BEACON_MS - CONNECTED_WINDOW_MS) {
                            wake.receiveCatching().getOrNull()
                        }
                    }
                    else -> {
                        val wait = if (hello != null && onScreen()) ACTIVE_BEACON_MS else IDLE_BEACON_MS
                        withTimeoutOrNull(wait) { wake.receiveCatching().getOrNull() }
                    }
                }
            }
        }
        // Beacons in: the side the engine picks connects.
        scope.launch(Dispatchers.IO) {
            val buf = ByteArray(2048)
            while (current() && isActive) {
                val packet = DatagramPacket(buf, buf.size)
                if (runCatching { socket.receive(packet) }.isFailure) {
                    delay(RETRY_PAUSE_MS) // a socket that keeps failing must not spin the CPU
                    continue
                }
                if (!current() || !discover()) continue
                val text = String(packet.data, 0, packet.length, Charsets.UTF_8)
                val peer = seen(text) ?: continue
                if (!peer.initiator || connections.containsKey(peer.address)) continue
                val hello = beacon(port) ?: continue
                val s = Socket()
                val admitted = synchronized(connectionLock) {
                    current() && discover() && handshakes.size < MAX_HANDSHAKES && handshakes.add(s)
                }
                if (!admitted) { runCatching { s.close() }; continue }
                val writer = try { runCatching {
                    s.connect(InetSocketAddress(packet.address, peer.port.toInt()), 3000)
                    BufferedWriter(OutputStreamWriter(s.getOutputStream(), Charsets.UTF_8)).apply {
                        write(hello); write("\n"); flush()
                    }
                }.getOrNull() } finally {
                    synchronized(connectionLock) { handshakes.remove(s) }
                }
                if (writer == null) {
                    runCatching { s.close() }
                    continue
                }
                open(peer.address, s, writer, turn = turn)
            }
        }
        // Connections in: only another device of ours, saying so with a beacon of its own.
        scope.launch(Dispatchers.IO) {
            while (current() && isActive) {
                val s = runCatching { listener.accept() }.getOrNull()
                if (s == null) {
                    delay(RETRY_PAUSE_MS)
                    continue
                }
                val admitted = synchronized(connectionLock) {
                    current() && discover() && handshakes.size < MAX_HANDSHAKES && handshakes.add(s)
                }
                if (!admitted) {
                    runCatching { s.close() }
                    continue
                }
                launch {
                    var registered = false
                    // A socket timeout limits each individual read; a peer can drip
                    // bytes to evade it. Recalculate a single monotonic deadline.
                    val deadline = android.os.SystemClock.elapsedRealtime() + HANDSHAKE_TIMEOUT_MS
                    var lastTimeout = 0
                    try {
                        val r = BufferedReader(InputStreamReader(s.getInputStream(), Charsets.UTF_8))
                        val hello = r.readLineMax(MAX_HELLO) {
                            val left = (deadline - android.os.SystemClock.elapsedRealtime()).toInt()
                            if (left <= 0) false else {
                                if (left != lastTimeout) { s.soTimeout = left; lastTimeout = left }
                                true
                            }
                        } ?: return@launch
                        val peer = seen(hello.trim()) ?: return@launch
                        if (peer.initiator) return@launch
                        s.soTimeout = 0
                        registered = open(peer.address, s, BufferedWriter(OutputStreamWriter(s.getOutputStream(), Charsets.UTF_8)), r, turn)
                    } catch (_: java.io.IOException) {
                        // The handshake ended before the device identified itself.
                    } finally {
                        synchronized(connectionLock) { handshakes.remove(s) }
                        if (!registered) runCatching { s.close() }
                    }
                }
            }
        }
    }

    private fun open(peer: String, s: Socket, w: BufferedWriter, reader: BufferedReader? = null, turn: Long): Boolean {
        val connection = Connection(s, w)
        synchronized(connectionLock) {
            if (!running || generation != turn || !discover() || connections.putIfAbsent(peer, connection) != null) {
                runCatching { s.close() }
                return false
            }
            try {
                onUp(peer)
            } catch (_: Exception) {
                connections.remove(peer, connection)
                runCatching { s.close() }
                return false
            }
            handshakes.remove(s)
            discoveryChanged.trySend(Unit)
        }
        scope.launch(Dispatchers.IO) {
            try {
                val r = reader ?: BufferedReader(InputStreamReader(s.getInputStream(), Charsets.UTF_8))
                while (running && connections[peer] === connection) {
                    val line = r.readLineMax(MAX_LINE) ?: break
                    synchronized(connectionLock) {
                        if (running && generation == turn && discover() && connections[peer] === connection) onFrame(peer, line)
                    }
                }
            } catch (_: java.io.IOException) {
                // The socket closed or the network went away.
            } finally {
                forget(peer, connection)
            }
        }
        return true
    }

    fun isOpen(peer: String): Boolean = connections.containsKey(peer)

    /** Stop existing LAN links as soon as the selected network policy disallows discovery. */
    fun refreshPolicy() {
        discoveryChanged.trySend(Unit)
        if (discover()) return
        synchronized(connectionLock) {
            releaseDiscoveryLock()
            for (socket in handshakes.toList()) runCatching { socket.close() }
            for ((peer, connection) in connections.entries.toList()) {
                if (connections.remove(peer, connection)) {
                    runCatching { connection.socket.close() }
                    onDown(peer)
                }
            }
        }
    }

    /** One frame to a device we are connected to; false when there is no connection (or it broke). */
    fun send(peer: String, frame: String): Boolean {
        if (!discover()) return false
        val connection = connections[peer] ?: return false
        val w = connection.writer
        return runCatching {
            synchronized(w) {
                if (!discover() || connections[peer] !== connection) return false
                w.write(frame); w.write("\n"); w.flush()
            }
        }.isSuccess.also { ok ->
            if (!ok) forget(peer, connection)
        }
    }

    private fun forget(peer: String, connection: Connection) {
        runCatching { connection.socket.close() }
        synchronized(connectionLock) {
            if (connections.remove(peer, connection)) {
                discoveryChanged.trySend(Unit)
                onDown(peer)
            }
        }
    }

    fun close(peer: String) {
        synchronized(connectionLock) {
            connections.remove(peer)?.let {
                discoveryChanged.trySend(Unit)
                runCatching { it.socket.close() }
            }
        }
    }

    fun stop() {
        val (oldServer, oldUdp, wake) = synchronized(connectionLock) {
            running = false
            generation++
            for (peer in connections.keys.toList()) close(peer)
            handshakes.forEach { runCatching { it.close() } }
            handshakes.clear()
            releaseDiscoveryLock()
            Triple(server.also { server = null }, udp.also { udp = null }, discoveryChanged)
        }
        runCatching { oldServer?.close() }
        runCatching { oldUdp?.close() }
        wake.close()
    }

    /** Caller holds connectionLock. */
    private fun releaseDiscoveryLock() {
        runCatching { lock?.release() }
        lock = null
    }

    private companion object {
        const val BEACON_PORT = 47_811
        const val ACTIVE_BEACON_MS = 5_000L
        const val IDLE_BEACON_MS = 30_000L
        const val CONNECTED_WINDOW_MS = 8_000L
        const val MAX_HANDSHAKES = 8
        const val HANDSHAKE_TIMEOUT_MS = 5_000L
        const val RETRY_PAUSE_MS = 250L
        const val MAX_LINE = 512 * 1024

        /** The longest first line (a beacon) taken from a connection that has proved nothing yet. */
        const val MAX_HELLO = 4096
    }
}

internal fun allLanPeersConnected(expected: Set<String>, connected: Set<String>): Boolean =
    expected.isNotEmpty() && connected.containsAll(expected)

/** A line of at most `max` characters, or null at the end of the stream or when it runs longer (never read to its end). */
internal fun BufferedReader.readLineMax(max: Int, beforeRead: (() -> Boolean)? = null): String? {
    val sb = StringBuilder()
    while (true) {
        if (beforeRead?.invoke() == false) return null
        val c = read()
        if (c < 0) return if (sb.isEmpty()) null else sb.toString()
        if (c == '\n'.code) return sb.toString().trimEnd('\r')
        if (sb.length >= max) return null
        sb.append(c.toChar())
    }
}
