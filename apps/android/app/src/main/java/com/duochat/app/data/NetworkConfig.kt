package com.duochat.app.data

import org.json.JSONArray
import org.json.JSONObject

enum class TransportMode {
    AUTOMATIC, BLUETOOTH_ONLY, OFFLINE_ONLY, INTERNET_ONLY, BATTERY_SAVER, PRIVATE_NETWORK;

    val allowsInternet: Boolean get() = this == AUTOMATIC || this == INTERNET_ONLY || this == BATTERY_SAVER
    val allowsBluetooth: Boolean get() = this != INTERNET_ONLY && this != PRIVATE_NETWORK
    val allowsPassiveBluetooth: Boolean get() = allowsBluetooth && this != BATTERY_SAVER
    val allowsLan: Boolean get() = this == AUTOMATIC || this == OFFLINE_ONLY || this == BATTERY_SAVER
}

data class TurnServer(
    val urls: List<String>,
    val username: String,
    val credential: String,
)

sealed class SignalingConfig {
    data class Nostr(val relays: List<String>) : SignalingConfig()
    data class Relay(val url: String) : SignalingConfig()
}

data class NetworkConfig(
    val stun: List<String> = DEFAULT_STUN,
    val turn: List<TurnServer> = emptyList(),
    val signaling: List<SignalingConfig> = listOf(SignalingConfig.Nostr(DEFAULT_NOSTR_RELAYS)),
    val storeForward: Boolean = true,
    val forceRelay: Boolean = false,
    val bluetooth: Boolean = true,
    val transportMode: TransportMode = TransportMode.AUTOMATIC,
    /** Use the TURN relay built into this release (if it has one) when a direct connection is not possible. */
    val builtinTurn: Boolean = true,
    /**
     * Maximum privacy: the relays are reached only through Tor (Orbot's SOCKS proxy on this phone), and no direct
     * connection is ever made, so nobody (friends, relays) learns this phone's IP address. Messages go through the
     * relays (store-and-forward), so they take seconds; live connections and file sending are off. Bluetooth still works.
     */
    val torMode: Boolean = false,
) {
    val allowsPublicBitChat: Boolean
        get() = bluetooth && transportMode.allowsPassiveBluetooth && !torMode

    fun toJson(): String {
        if (transportMode == TransportMode.PRIVATE_NETWORK) {
            return privateNetwork(torMode)
                .copy(transportMode = TransportMode.BLUETOOTH_ONLY)
                .legacyJson()
                .put("transportPolicy", JSONObject().put("version", 1).put("mode", transportMode.name))
                .toString()
        }
        return legacyJson().toString()
    }

    private fun legacyJson(): JSONObject {
        val json = JSONObject()
            .put("stun", JSONArray(stun))
            .put(
                "turn",
                JSONArray(
                    turn.map {
                        JSONObject()
                            .put("urls", JSONArray(it.urls))
                            .put("username", it.username)
                            .put("credential", it.credential)
                    },
                ),
            )
            .put(
                "signaling",
                JSONArray(
                    signaling.map {
                        when (it) {
                            is SignalingConfig.Nostr -> JSONObject().put("kind", "nostr").put("relays", JSONArray(it.relays))
                            is SignalingConfig.Relay -> JSONObject().put("kind", "relay").put("url", it.url)
                        }
                    },
                ),
            )
            .put("storeForward", storeForward)
            .put("forceRelay", forceRelay)
            .put("bluetooth", bluetooth)
        // Written only when switched off, so saved settings and the shared vectors stay as they were.
        if (!builtinTurn) json.put("builtinTurn", false)
        if (torMode) json.put("torMode", true)

        when (transportMode) {
            TransportMode.OFFLINE_ONLY, TransportMode.BATTERY_SAVER -> {
                val fallback = if (transportMode == TransportMode.OFFLINE_ONLY) TransportMode.BLUETOOTH_ONLY else TransportMode.INTERNET_ONLY
                json.put("transportMode", fallback.name)
                json.put("transportPolicy", JSONObject().put("version", 1).put("mode", transportMode.name))
            }
            TransportMode.AUTOMATIC -> Unit
            else -> json.put("transportMode", transportMode.name)
        }
        return json
    }

    companion object {
        // One public server, not two: every STUN server sees this phone's address each time it starts a connection.
        val DEFAULT_STUN = listOf(
            "stun:stun.cloudflare.com:3478",
            "stun:stun.l.google.com:19302",
            "stun:stun1.l.google.com:19302",
            "stun:global.stun.twilio.com:3478",
            "stun:stun.nextcloud.com:443",
            "stun:stun.telnyx.com:3478",
        )
        val DEFAULT_NOSTR_RELAYS = listOf("wss://relay.damus.io", "wss://nos.lol", "wss://relay.primal.net")

        fun isStunUrl(value: String) = isIceUrl(value, "stun", "stuns")
        fun isTurnUrl(value: String) = isIceUrl(value, "turn", "turns")

        private fun isIceUrl(value: String, vararg schemes: String): Boolean {
            val m = Regex("^([a-z]+):[^\\s]+$", RegexOption.IGNORE_CASE).find(value.trim()) ?: return false
            return m.groupValues[1].lowercase() in schemes
        }

        fun isWsUrl(value: String): Boolean = try {
            val uri = java.net.URI(value)
            (uri.scheme == "ws" || uri.scheme == "wss") && !uri.host.isNullOrEmpty()
        } catch (_: Exception) {
            false
        }

        fun parseStunList(text: String): List<String> =
            text.split(',', '\n', ' ', ';').map { it.trim() }.filter { it.isNotEmpty() && isStunUrl(it) }

        fun parseTurnUrls(text: String): List<String> =
            text.split(',', '\n', ' ', ';').map { it.trim() }.filter { it.isNotEmpty() && isTurnUrl(it) }

        fun parseWsList(text: String): List<String> =
            text.split(',', '\n', ' ', ';').map { it.trim() }.filter { it.isNotEmpty() && isWsUrl(it) }

        private fun strings(array: JSONArray?): List<String> =
            if (array == null) emptyList()
            else (0 until array.length()).mapNotNull { (array.opt(it) as? String)?.trim() }
                .filter { it.isNotEmpty() && it.length <= 512 }

        internal fun privateNetwork(torMode: Boolean) = NetworkConfig(
            stun = emptyList(),
            signaling = emptyList(),
            storeForward = false,
            bluetooth = false,
            transportMode = TransportMode.PRIVATE_NETWORK,
            builtinTurn = false,
            torMode = torMode,
        )

        fun fromJson(raw: String?, fallback: NetworkConfig = NetworkConfig()): NetworkConfig {
            if (raw == null) return fallback
            return try {
                val json = JSONObject(raw)
                val policy = json.optJSONObject("transportPolicy")
                val setting = if (json.has("transportPolicy")) {
                    if (policy != null && policy.opt("version") == 1) policy.opt("mode") else null
                } else if (json.has("transportMode")) json.opt("transportMode") else fallback.transportMode.name
                val mode = TransportMode.entries.firstOrNull { it.name == setting }

                if (mode == TransportMode.PRIVATE_NETWORK) {
                    return privateNetwork(json.optBoolean("torMode", fallback.torMode))
                }
                val stun = if (json.optJSONArray("stun") != null) {
                    strings(json.optJSONArray("stun")).filter(::isStunUrl)
                } else fallback.stun
                val turnArray = json.optJSONArray("turn")
                val turn = if (turnArray != null) {
                    (0 until turnArray.length()).mapNotNull { index ->
                        val entry = turnArray.optJSONObject(index) ?: return@mapNotNull null
                        val urls = strings(entry.optJSONArray("urls")).filter(::isTurnUrl)
                        val username = entry.opt("username") as? String
                        val credential = entry.opt("credential") as? String
                        if (urls.isEmpty() || username == null || credential == null) null
                        else TurnServer(urls, username, credential)
                    }
                } else fallback.turn
                val signalingArray = json.optJSONArray("signaling")
                val signaling = if (signalingArray != null) {
                    (0 until signalingArray.length()).mapNotNull { index ->
                        val entry = signalingArray.optJSONObject(index) ?: return@mapNotNull null
                        when (entry.opt("kind")) {
                            "nostr" -> strings(entry.optJSONArray("relays")).filter(::isWsUrl)
                                .takeIf { it.isNotEmpty() }?.let { SignalingConfig.Nostr(it) }
                            "relay" -> (entry.opt("url") as? String)?.trim()
                                ?.takeIf { it.isNotEmpty() && it.length <= 512 && isWsUrl(it) }
                                ?.let { SignalingConfig.Relay(it) }
                            else -> null
                        }
                    }
                } else fallback.signaling

                NetworkConfig(
                    stun = stun,
                    turn = turn,
                    signaling = signaling,
                    storeForward = if (json.has("storeForward")) json.opt("storeForward") == true else true,
                    forceRelay = json.opt("forceRelay") == true,
                    bluetooth = mode != null && json.opt("bluetooth") != false,
                    transportMode = mode ?: TransportMode.BLUETOOTH_ONLY,
                    builtinTurn = json.opt("builtinTurn") != false,
                    torMode = json.opt("torMode") == true,
                )
            } catch (_: Exception) {
                fallback.copy(bluetooth = false, transportMode = TransportMode.BLUETOOTH_ONLY)
            }
        }
    }
}

/** One pasteable line that carries a relay (TURN) setup. Same format as the TypeScript `PRIVCORD-TURN1:` string. */
object TurnShare {
    const val PREFIX = "PRIVCORD-TURN1:"

    fun parse(text: String): TurnServer? {
        val t = text.trim()
        if (!t.startsWith(PREFIX) || t.length > 2000) return null
        return try {
            val raw = java.util.Base64.getUrlDecoder().decode(t.removePrefix(PREFIX))
            parseJson(JSONObject(String(raw, Charsets.UTF_8)))
        } catch (_: Exception) {
            null
        }
    }

    internal fun parseJson(o: JSONObject): TurnServer? {
        val arr = o.optJSONArray("u") ?: return null
        val urls = (0 until arr.length()).map { arr.opt(it) as? String ?: return null }
        val name = o.optString("n"); val cred = o.optString("c")
        if (urls.isEmpty() || urls.size > 6 || name.isEmpty() || cred.isEmpty()) return null
        if (urls.any { !(it.startsWith("turn:") || it.startsWith("turns:")) }) return null
        return TurnServer(urls, name, cred)
    }
}

/** Store-and-forward as the engine should run it: Tor mode has no live connection, so it always needs it. */
val NetworkConfig.relaysMessages: Boolean get() =
    transportMode != TransportMode.PRIVATE_NETWORK && (storeForward || torMode)

/** Whether a TURN relay is available at all (needed to hide the IP address from friends without Tor). */
val NetworkConfig.hasTurn: Boolean get() = turn.isNotEmpty() || (builtinTurn && com.duochat.app.p2p.hasBuiltinTurn)
