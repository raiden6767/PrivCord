package com.duochat.app.rustcore

import com.duochat.app.data.NetworkConfig
import com.duochat.app.data.TransportMode
import com.duochat.app.signaling.FOREGROUND_PING_SECONDS
import com.duochat.app.signaling.SignalingStatus
import kotlinx.coroutines.CoroutineScope
import uniffi.privcord_ffi.PrivateRelayCallbacks
import uniffi.privcord_ffi.SignalKind

/** Connects one running profile to its own relay socket and scoped engine callbacks. */
internal class PrivateRelayTransport(
    connection: PrivateRelayConnection,
    scope: CoroutineScope,
    private val network: () -> NetworkConfig,
    deliver: (namespace: String, mailbox: String, blob: String) -> Unit,
    changed: () -> Unit,
    pingSeconds: (quietMs: Long) -> Int = { FOREGROUND_PING_SECONDS },
) : PrivateRelayCallbacks, AutoCloseable {
    private val namespace = connection.namespace
    private val sockets = RelaySockets(
        scope, network, { mailbox, blob -> deliver(namespace, mailbox, blob) }, changed,
        pingSeconds = pingSeconds, privateRelay = connection,
    )

    fun reconfigure() = sockets.reconfigure()
    fun networkChanged(available: Boolean) = sockets.networkChanged(available)
    fun pingPolicyChanged(forceFaster: Boolean) = sockets.pingPolicyChanged(forceFaster)
    fun status() = sockets.status()
    override fun close() = sockets.stop()

    private fun active(scope: String) =
        namespace == scope && network().transportMode == TransportMode.PRIVATE_NETWORK

    override fun available(namespace: String) =
        active(namespace) && sockets.status() == SignalingStatus.ONLINE

    override fun subscribe(namespace: String, mailbox: String) =
        active(namespace) && sockets.subscribe(mailbox)

    override fun unsubscribe(namespace: String, mailbox: String) {
        if (this.namespace == namespace) sockets.unsubscribe(mailbox)
    }

    override fun publish(namespace: String, mailbox: String, blob: String, kind: SignalKind, ttlSec: UInt) =
        available(namespace) && ttlSec <= Int.MAX_VALUE.toUInt() &&
            sockets.put(mailbox, blob, kind == SignalKind.LIVE, ttlSec.toInt())
}
