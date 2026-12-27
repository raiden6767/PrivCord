package com.duochat.app.data

import org.json.JSONArray
import org.json.JSONObject

/**
 * "Use my server": one address (and a token if the server asks for one). The relay, STUN and a short-lived TURN login come
 * from the server itself (GET /.well-known/privcord-server, GET /turn; see crates/privcord-server/src/net.rs). They are laid
 * over the saved network settings when the engine reads them and never written into them.
 */
data class SavedServer(
    val base: String, val token: String, val name: String, val key: String = "",
    val capabilitiesRequired: Boolean = false,
) {
    fun relayUrl(): String {
        val ws = MyServer.wsBase(base)
        return if (token.isEmpty()) ws else "$ws/?token=" + java.net.URLEncoder.encode(token, "UTF-8")
    }
}

data class ServerTurn(val urls: List<String>, val username: String, val credential: String, val expiresAt: Long)

/**
 * Who the server proved it is. VERIFIED: it holds the key pinned when it was added. NEW: first time, the key is pinned now.
 * UNVERIFIED: an older server with no identity. CHANGED: it is NOT the server that was added, so nothing is sent to it.
 */
data class ServerIdentity(val state: State, val key: String, val fingerprint: String) {
    enum class State { VERIFIED, NEW, UNVERIFIED, CHANGED }
}

data class ServerInfo(
    val stun: List<String>,
    val turn: ServerTurn?,
    val checkedAt: Long,
    val error: String? = null,
    val identity: ServerIdentity? = null,
    val capabilitiesVerified: Boolean = false,
    val relay: Boolean = true,
)

/** What checks a server's identity: the Rust crypto in the app (`serverVerifyProof`), a fake in tests. */
interface IdentityChecker {
    fun verify(key: String, nonce: String, sig: String): Boolean
    fun verifyCapabilities(key: String, nonce: String, proof: String): Boolean = false
    fun verifyPrivateProfile(key: String, nonce: String, network: String, proof: String): String? = null
    fun fingerprint(key: String): String
}

/** The Rust implementation (a separate object, so the native library is loaded only when this is used). */
object RustIdentityChecker : IdentityChecker {
    override fun verify(key: String, nonce: String, sig: String) = uniffi.privcord_ffi.serverVerifyProof(key, nonce, sig)
    override fun verifyCapabilities(key: String, nonce: String, proof: String) =
        uniffi.privcord_ffi.serverVerifyCapabilities(key, nonce, proof)
    override fun verifyPrivateProfile(key: String, nonce: String, network: String, proof: String) =
        uniffi.privcord_ffi.serverVerifyPrivateProfile(key, nonce, network, proof)
    override fun fingerprint(key: String) = uniffi.privcord_ffi.serverFingerprint(key)
}

class MyServerException(message: String, val kind: Kind) : Exception(message) {
    enum class Kind { UNREACHABLE, UNAUTHORIZED, NOT_PRIVCORD, NEEDS_TOKEN, INVALID, IDENTITY_CHANGED }
}

/** (status, body) of a GET with an optional bearer token. Throws on a network failure. */
typealias Fetch = (url: String, token: String) -> Pair<Int, String>

data class VerifiedPrivateRelay(val base: String, val key: String, val network: String, val profileNamespace: String)

object MyServer {
    internal const val MAX_PRIVATE_PROOF_BYTES = 4096
    const val MAX_SERVERS = 4
    const val REFRESH_BEFORE_MS = 15 * 60_000L
    const val RECHECK_MS = 6 * 3_600_000L

    /** Checks who is answering. Set when the app starts; null (nothing is checked) in unit tests that do not need it. */
    @Volatile
    var checker: IdentityChecker? = null

    private val keyRegex = Regex("^[0-9a-f]{64}$", RegexOption.IGNORE_CASE)

    private fun randomNonce(): String {
        val b = ByteArray(16)
        java.security.SecureRandom().nextBytes(b)
        return b.joinToString("") { "%02x".format(it) }
    }

    private fun changed(message: String) = MyServerException(message, MyServerException.Kind.IDENTITY_CHANGED)

    /**
     * Checks who is answering BEFORE a token or login is sent to it: the server shows its key and signs a fresh challenge. A
     * server added before has its key pinned; a different key, or a server that stops proving anything, is refused.
     */
    private fun checkIdentity(fetch: Fetch, base: String, pinned: String): ServerIdentity {
        val check = checker
        if (check == null) {
            if (pinned.isNotEmpty()) throw changed("This app cannot verify the saved server identity.")
            return ServerIdentity(ServerIdentity.State.UNVERIFIED, "", "")
        }
        val shown = try {
            get(fetch, "$base/identity", "")
        } catch (e: MyServerException) {
            if (e.kind == MyServerException.Kind.UNREACHABLE) throw e
            null // an older server has no /identity
        }
        val key = shown?.optString("key")?.takeIf { keyRegex.matches(it) }?.lowercase().orEmpty()
        if (key.isEmpty()) {
            if (pinned.isNotEmpty()) throw changed("This server no longer proves who it is, although it did when you added it. It may not be your server. Nothing was sent to it.")
            return ServerIdentity(ServerIdentity.State.UNVERIFIED, "", "")
        }
        val fingerprint = check.fingerprint(key)
        if (pinned.isNotEmpty() && key != pinned) {
            throw changed("This is a different server from the one you added (its fingerprint is $fingerprint, not ${check.fingerprint(pinned)}). It may be an imposter. Nothing was sent to it.")
        }
        val nonce = randomNonce()
        val proof = try {
            get(fetch, "$base/identity/prove?nonce=$nonce", "")
        } catch (_: MyServerException) {
            null
        }
        val sig = proof?.optString("sig").orEmpty()
        if (proof == null || proof.optString("key") != key || proof.optString("nonce") != nonce || !check.verify(key, nonce, sig)) {
            throw changed("This server showed an identity but could not prove it holds it. It may not be your server. Nothing was sent to it.")
        }
        return ServerIdentity(if (pinned.isNotEmpty()) ServerIdentity.State.VERIFIED else ServerIdentity.State.NEW, key, fingerprint)
    }

    private fun checkCapabilities(
        fetch: Fetch, base: String, identity: ServerIdentity, version: Any?, required: Boolean,
    ): JSONObject? {
        if (version == null && !required) return null
        val check = checker
        fun reject() = changed("The server could not verify its advertised network capabilities.")
        if ((version != null && version != 1) || identity.key.isEmpty() || check == null) throw reject()
        val nonce = randomNonce()
        val proof = try {
            get(fetch, "$base/identity/capabilities?nonce=$nonce", "")
        } catch (e: MyServerException) {
            if (e.kind == MyServerException.Kind.UNREACHABLE) throw e
            throw reject()
        }
        if (!check.verifyCapabilities(identity.key, nonce, proof.toString())) throw reject()
        return proof.optJSONObject("capabilities") ?: throw reject()
    }

    fun candidates(input: String): List<String> {
        val text = input.trim()
        if (text.isEmpty() || text.length > 300 || text.any { it.isWhitespace() }) return emptyList()
        val m = Regex("^([a-zA-Z][a-zA-Z0-9+.-]*)://(.*)$").find(text)
        val scheme = m?.groupValues?.get(1)?.lowercase()
        val rest = m?.groupValues?.get(2) ?: text
        val host = rest.split('/', '?', '#').first()
        if (host.isEmpty() || host.contains('@')) return emptyList()
        return when (scheme) {
            null -> listOf("https://$host", "http://$host")
            "https", "wss" -> listOf("https://$host")
            "http", "ws" -> listOf("http://$host")
            else -> emptyList()
        }
    }

    private val bootstrapPattern = Regex("""^(https://[^/?#@\\\s]+)/?#privcord-node=([0-9a-fA-F]{64})$""")

    /** The URL fragment carries the expected public key and stays on the device. */
    private fun bootstrapAddress(input: String): Pair<String, String>? {
        if (!input.contains("#privcord-node", ignoreCase = true)) return null
        val match = bootstrapPattern.matchEntire(input.trim()) ?: throw MyServerException(
            "Use an HTTPS bootstrap address with a valid server public key.", MyServerException.Kind.INVALID,
        )
        return match.groupValues[1] to match.groupValues[2].lowercase()
    }

    /** Credential-free provisioning check. Run off the main thread. */
    fun verifyPrivateRelay(
        provisionedAddress: String, network: String,
        fetch: Fetch = { url, _ -> httpGet(url, "", privateProof = true) },
    ): VerifiedPrivateRelay = verifyPrivateRelayProof(provisionedAddress, network, fetch).first

    internal fun verifyPrivateRelayProof(
        provisionedAddress: String, network: String, fetch: Fetch,
    ): Pair<VerifiedPrivateRelay, uniffi.privcord_ffi.PrivateProfileProof> {
        val pin = bootstrapAddress(provisionedAddress)
        val origin = pin?.first?.let { runCatching { java.net.URI(it) }.getOrNull() }
        if (pin == null || origin?.host == null || origin.port > 65535 ||
            !Regex("^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$").matches(network)
        ) {
            throw MyServerException(
                "Use a pinned HTTPS address and the private network ID from your operator.",
                MyServerException.Kind.INVALID,
            )
        }
        fun reject() = changed("The relay could not prove membership in the expected private network.")
        val check = checker ?: throw reject()
        val (base, key) = pin
        val nonce = randomNonce()
        val (status, proof) = try {
            fetch("$base/identity/capabilities?nonce=$nonce", "")
        } catch (_: Exception) {
            throw reject()
        }
        if (status !in 200..299 || proof.toByteArray(Charsets.UTF_8).size > MAX_PRIVATE_PROOF_BYTES) throw reject()
        val profileNamespace = check.verifyPrivateProfile(key, nonce, network, proof)
            ?.takeIf { Regex("^private-v1-[0-9a-f]{64}$").matches(it) } ?: throw reject()
        return VerifiedPrivateRelay(base, key, network, profileNamespace) to
            uniffi.privcord_ffi.PrivateProfileProof(key, network, nonce, proof)
    }

    /** Plain http is for this machine and private networks only: a token must never cross the internet unencrypted. */
    fun isPrivateHost(base: String): Boolean {
        val host = base.replaceFirst(Regex("^https?://", RegexOption.IGNORE_CASE), "").replace(Regex(":\\d+$"), "").trim('[', ']').lowercase()
        if (host == "localhost" || host.endsWith(".local") || host.endsWith(".localhost") || host == "::1") return true
        val p = Regex("^(\\d+)\\.(\\d+)\\.\\d+\\.\\d+$").find(host)?.groupValues ?: return false
        val a = p[1].toInt()
        val b = p[2].toInt()
        return a == 10 || a == 127 || (a == 192 && b == 168) || (a == 172 && b in 16..31) || (a == 100 && b in 64..127)
    }

    fun wsBase(base: String) = base.replaceFirst(Regex("^http", RegexOption.IGNORE_CASE), "ws")

    /** A plain `turn:` address is also the server's STUN address (the same port answers both). */
    fun stunFromTurn(urls: List<String>) =
        urls.filter { Regex("^turn:[^\\s?]+$", RegexOption.IGNORE_CASE).matches(it) }.map { "stun:" + it.substring(5) }

    private fun get(fetch: Fetch, url: String, token: String): JSONObject {
        val (status, body) = try {
            fetch(url, token)
        } catch (_: Exception) {
            throw MyServerException("Could not reach that address. Check it, and that the server is running.", MyServerException.Kind.UNREACHABLE)
        }
        if (status == 401) {
            throw if (token.isEmpty()) {
                MyServerException("This server needs an access token. Ask the person who runs it.", MyServerException.Kind.NEEDS_TOKEN)
            } else {
                MyServerException("The server did not accept the token.", MyServerException.Kind.UNAUTHORIZED)
            }
        }
        if (status !in 200..299) throw MyServerException("The server answered $status.", MyServerException.Kind.NOT_PRIVCORD)
        return try {
            JSONObject(body)
        } catch (_: Exception) {
            throw MyServerException("That address answers, but it does not look like a PrivCord server.", MyServerException.Kind.NOT_PRIVCORD)
        }
    }

    private fun strings(a: JSONArray?): List<String> =
        if (a == null) emptyList() else (0 until a.length()).mapNotNull { (a.opt(it) as? String)?.takeIf { s -> s.isNotEmpty() && s.length < 300 } }

    fun discover(
        input: String, token: String, fetch: Fetch, now: Long = System.currentTimeMillis(),
        pinned: String = "", capabilitiesRequired: Boolean = false, configuredBase: String? = null,
    ): Pair<SavedServer, ServerInfo> {
        val bootstrap = bootstrapAddress(input)
        if (bootstrap != null && pinned.isNotEmpty() && bootstrap.second != pinned) {
            throw changed("This bootstrap address specifies a different key from the saved server.")
        }
        val expectedKey = bootstrap?.second ?: pinned
        // The app does not allow unencrypted traffic at all (usesCleartextTraffic is off), so only https is tried.
        val all = candidates(bootstrap?.first ?: configuredBase ?: input)
        val tries = all.filter { it.startsWith("https://") }
        if (all.isNotEmpty() && tries.isEmpty()) {
            throw MyServerException("This app only connects to servers over https. Give the server a certificate (see its README) and use an https address.", MyServerException.Kind.INVALID)
        }
        if (tries.isEmpty()) throw MyServerException("Type the server’s address, for example relay.example.com.", MyServerException.Kind.INVALID)
        var last: MyServerException? = null
        for (base in tries) {
            try {
                // What the server offers is public, so it is read without the token; who is answering is checked before the token goes anywhere.
                val about = get(fetch, "$base/.well-known/privcord-server", "")
                if (about.optString("name") != "privcord-server") {
                    throw MyServerException("That address answers, but it is not a PrivCord server.", MyServerException.Kind.NOT_PRIVCORD)
                }
                if (about.has("private_network_id")) {
                    throw changed("This relay requires a Private Network profile.")
                }
                val identity = checkIdentity(fetch, base, expectedKey)
                val roles = checkCapabilities(fetch, base, identity, about.opt("capability_proof_version"), capabilitiesRequired || bootstrap != null)
                val requiresToken = roles?.getBoolean("requires_token") ?: about.optBoolean("requires_token", false)
                if (requiresToken && token.isEmpty()) {
                    throw MyServerException("This server needs an access token. Ask the person who runs it.", MyServerException.Kind.NEEDS_TOKEN)
                }
                val turnAbout = about.optJSONObject("turn")
                val turn = if (roles?.getBoolean("turn") ?: (turnAbout != null)) {
                    val path = if (roles != null) "/turn" else turnAbout?.optString("credentials", "/turn")
                        ?.takeIf { it.startsWith("/") } ?: "/turn"
                    val t = get(fetch, "$base$path", token)
                    val urls = strings(t.optJSONArray("urls"))
                    val user = t.optString("username")
                    val cred = t.optString("credential")
                    if (urls.isEmpty() || user.isEmpty() || cred.isEmpty()) {
                        throw MyServerException("The server sent a TURN login that cannot be used.", MyServerException.Kind.INVALID)
                    }
                    val ttl = t.optLong("ttl", 3600L).takeIf { s -> s > 0 } ?: 3600L
                    ServerTurn(urls, user, cred, now + ttl * 1000)
                } else null
                val saved = SavedServer(base, token, base.replaceFirst(Regex("^https?://"), ""), identity.key.ifEmpty { expectedKey }, roles != null)
                return saved to ServerInfo(
                    turn?.let { stunFromTurn(it.urls) } ?: emptyList(), turn, now, null, identity,
                    capabilitiesVerified = roles != null, relay = roles?.getBoolean("relay") ?: true,
                )
            } catch (e: MyServerException) {
                last = e
                // A wrong or missing token, or a server that is not the one that was added, is the answer.
                if (e.kind == MyServerException.Kind.UNAUTHORIZED || e.kind == MyServerException.Kind.NEEDS_TOKEN || e.kind == MyServerException.Kind.IDENTITY_CHANGED) break
            }
        }
        throw last ?: MyServerException("Could not reach that address.", MyServerException.Kind.UNREACHABLE)
    }

    /** Asks again; on a failure the old answer stays usable and carries the reason. */
    fun refresh(saved: SavedServer, previous: ServerInfo?, fetch: Fetch, now: Long = System.currentTimeMillis()): ServerInfo =
        try {
            discover(saved.base, saved.token, fetch, now, saved.key, saved.capabilitiesRequired || previous?.capabilitiesVerified == true).second
        } catch (e: MyServerException) {
            if (e.kind == MyServerException.Kind.IDENTITY_CHANGED) {
                // A different server at this address: nothing of it is used (no relay, no login) until the person looks at it.
                ServerInfo(emptyList(), null, now, e.message, ServerIdentity(ServerIdentity.State.CHANGED, saved.key, ""))
            } else {
                previous?.copy(error = e.message) ?: ServerInfo(emptyList(), null, now, e.message)
            }
        }

    fun needsRefresh(info: ServerInfo?, now: Long = System.currentTimeMillis()): Boolean {
        if (info == null) return true
        if (info.turn != null && info.turn.expiresAt - now < REFRESH_BEFORE_MS) return true
        return now - info.checkedAt > (if (info.error != null) 60_000L else RECHECK_MS)
    }

    /** The saved settings with what the servers offer laid over them. */
    fun overlay(net: NetworkConfig, servers: List<Pair<SavedServer, ServerInfo?>>, now: Long = System.currentTimeMillis()): NetworkConfig {
        if (net.transportMode == TransportMode.PRIVATE_NETWORK) return net
        if (servers.isEmpty()) return net
        val stun = net.stun.toMutableList()
        val turn = net.turn.toMutableList()
        val signaling = net.signaling.toMutableList()
        for ((saved, info) in servers) {
            // A server that is not the one that was added gets nothing: no relay address (it would carry the token), no login.
            val identity = info?.identity
            if (identity?.state == ServerIdentity.State.CHANGED || (saved.capabilitiesRequired && info?.capabilitiesVerified != true)) continue
            if (saved.key.isNotEmpty() &&
                (info == null || identity == null || identity.key != saved.key ||
                    (identity.state != ServerIdentity.State.VERIFIED && identity.state != ServerIdentity.State.NEW) ||
                    now - info.checkedAt >= RECHECK_MS)
            ) continue
            val relay = SignalingConfig.Relay(saved.relayUrl())
            if (info?.relay != false && relay !in signaling) signaling.add(relay)
            if (info == null) continue
            info.stun.forEach { if (it !in stun) stun.add(0, it) }
            val t = info.turn
            if (t != null && t.expiresAt > now) turn.add(TurnServer(t.urls, t.username, t.credential))
        }
        return net.copy(stun = stun, turn = turn, signaling = signaling)
    }

    fun toJson(servers: List<SavedServer>): JSONArray =
        JSONArray(servers.map {
            JSONObject().put("base", it.base).put("token", it.token).put("name", it.name)
                .put("key", it.key).put("capabilitiesRequired", it.capabilitiesRequired)
        })

    fun fromJson(a: JSONArray?): List<SavedServer> {
        if (a == null) return emptyList()
        val out = mutableListOf<SavedServer>()
        for (i in 0 until a.length()) {
            val o = a.optJSONObject(i) ?: continue
            val base = candidates(o.optString("base")).firstOrNull() ?: continue
            if (out.any { it.base == base }) continue
            val name = o.optString("name").trim().take(80).ifEmpty { base.replaceFirst(Regex("^https?://"), "") }
            val key = o.optString("key").takeIf { keyRegex.matches(it) }?.lowercase().orEmpty()
            val required = o.optBoolean("capabilitiesRequired", false)
            if (required && key.isEmpty()) continue
            out.add(SavedServer(base, o.optString("token").take(512), name, key, required))
            if (out.size >= MAX_SERVERS) break
        }
        return out
    }

    /** A plain HTTP GET for the app (call off the main thread). */
    fun httpGet(url: String, token: String): Pair<Int, String> = httpGet(url, token, privateProof = false)

    private fun httpGet(url: String, token: String, privateProof: Boolean): Pair<Int, String> {
        require(!privateProof || (url.startsWith("https://") && token.isEmpty()))
        val c = java.net.URL(url).openConnection() as java.net.HttpURLConnection
        try {
            c.instanceFollowRedirects = false
            c.connectTimeout = 8000
            c.readTimeout = 8000
            if (privateProof) c.useCaches = false
            if (token.isNotEmpty()) c.setRequestProperty("Authorization", "Bearer $token")
            val status = c.responseCode
            if (privateProof && status !in 200..299) return status to ""
            val body = (if (status in 200..299) c.inputStream else c.errorStream)?.use {
                val bytes = ByteArray(if (privateProof) MAX_PRIVATE_PROOF_BYTES + 1 else 65537)
                var size = 0
                // The read timeout is per read: a server sending a byte every few seconds would otherwise hold this for days.
                val deadline = System.nanoTime() + 20_000_000_000L
                while (size < bytes.size) {
                    require(System.nanoTime() < deadline) { "The server answered too slowly" }
                    val read = it.read(bytes, size, bytes.size - size)
                    if (read <= 0) break
                    size += read
                }
                require(size < bytes.size) { "Server response is too large" }
                if (privateProof) {
                    Charsets.UTF_8.newDecoder().decode(java.nio.ByteBuffer.wrap(bytes, 0, size)).toString()
                } else {
                    String(bytes, 0, size, Charsets.UTF_8)
                }
            } ?: ""
            return status to body
        } finally {
            c.disconnect()
        }
    }
}

/** What each saved server last offered (in memory only: the TURN login lasts an hour). */
object MyServerState {
    private val info = java.util.concurrent.ConcurrentHashMap<String, ServerInfo>()
    fun get(base: String): ServerInfo? = info[base]
    fun set(base: String, value: ServerInfo) { info[base] = value }
}
