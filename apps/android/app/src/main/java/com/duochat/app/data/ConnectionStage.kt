package com.duochat.app.data

import com.duochat.app.signaling.SignalingStatus

/**
 * How far the connection to one friend has got, in plain words. Mirrors apps/desktop/src/lib/connectionStage.ts: same steps,
 * same sentences, same tests. `step`: 0 nothing yet, 1 looking for them, 2 setting up the secure line, 3 connected.
 */
data class ConnectionStage(val step: Int, val label: String, val hint: String)

data class StageFacts(
    val connected: Boolean,
    val connecting: Boolean,
    val awaitingAcceptance: Boolean,
    val signaling: SignalingStatus,
    val attempts: Int,
    val sawPeerReply: Boolean,
)

fun connectionStage(f: StageFacts, name: String): ConnectionStage = when {
    f.connected -> ConnectionStage(3, "Connected", "Messages go straight between your devices.")
    f.awaitingAcceptance -> ConnectionStage(0, "Waiting for $name to accept", "$name needs to open PrivCord and tap Accept. Then you connect.")
    f.signaling != SignalingStatus.ONLINE -> ConnectionStage(
        0, "Not connected to the connection service",
        "Phones across the internet cannot find each other until it is back. Check Settings > Connection.",
    )
    f.sawPeerReply -> ConnectionStage(2, "Setting up a secure line", "$name answered. Your devices are agreeing on a safe route; this usually takes a few seconds.")
    f.connecting || f.attempts > 0 -> ConnectionStage(1, "Looking for $name", "Waiting for $name's device to answer. Both devices need PrivCord open.")
    else -> ConnectionStage(0, "$name is not online", "You connect when $name opens PrivCord. Messages you send wait until then.")
}
