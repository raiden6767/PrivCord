package com.duochat.app.data

import kotlinx.coroutines.suspendCancellableCoroutine
import okhttp3.Call
import okhttp3.Callback
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import org.json.JSONObject
import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

internal fun NetworkConfig.allowsMatrixConnection(): Boolean =
    transportMode.allowsInternet && !forceRelay && !torMode

internal data class MatrixLine(
    val id: String,
    val sender: String,
    val body: String,
)

internal data class MatrixHistory(
    val lines: List<MatrixLine>,
    val encryptedCount: Int,
)

/** An explicit, foreground Matrix Client-Server API session. Credentials stay in memory. */
internal class MatrixClient private constructor(
    private val origin: HttpUrl,
    private val token: String,
    private val http: OkHttpClient,
) {
    suspend fun account(): String {
        val id = get(endpoint("account", "whoami")).optString("user_id")
        if (!validId(id, '@')) throw IOException("The homeserver did not return a Matrix user ID.")
        return id
    }

    suspend fun joinedRooms(): List<String> {
        val rooms = get(endpoint("joined_rooms")).optJSONArray("joined_rooms")
            ?: throw IOException("The homeserver did not return joined rooms.")
        return (0 until rooms.length()).mapNotNull { index ->
            (rooms.opt(index) as? String)?.takeIf { validId(it, '!') }
        }.distinct().sorted().take(500)
    }

    suspend fun history(roomId: String): MatrixHistory {
        require(validId(roomId, '!')) { "Invalid Matrix room ID." }
        val url = endpoint("rooms", roomId, "messages").newBuilder()
            .addQueryParameter("dir", "b")
            .addQueryParameter("limit", "30")
            .build()
        val chunk = get(url).optJSONArray("chunk") ?: throw IOException("The homeserver did not return a timeline.")
        var encrypted = 0
        val lines = (0 until minOf(chunk.length(), 30)).mapNotNull { index ->
            val event = chunk.optJSONObject(index) ?: return@mapNotNull null
            when (event.optString("type")) {
                "m.room.encrypted" -> {
                    encrypted++
                    null
                }
                "m.room.message" -> {
                    val content = event.optJSONObject("content") ?: return@mapNotNull null
                    val id = event.opt("event_id") as? String ?: return@mapNotNull null
                    val sender = event.opt("sender") as? String ?: return@mapNotNull null
                    val text = content.opt("body") as? String ?: return@mapNotNull null
                    if (content.optString("msgtype") != "m.text" || !validId(id, '$') || !validId(sender, '@')) {
                        return@mapNotNull null
                    }
                    MatrixLine(id, sender, text.take(4096))
                }
                else -> null
            }
        }.distinctBy { it.id }.asReversed()
        return MatrixHistory(lines, encrypted)
    }

    private fun endpoint(vararg segments: String): HttpUrl =
        origin.newBuilder().addPathSegments("_matrix/client/v3").apply {
            segments.forEach { addPathSegment(it) }
        }.build()

    private suspend fun get(url: HttpUrl): JSONObject = suspendCancellableCoroutine { continuation ->
        val request = Request.Builder()
            .url(url)
            .header("Authorization", "Bearer $token")
            .header("Accept", "application/json")
            .build()
        val call = http.newCall(request)
        continuation.invokeOnCancellation { call.cancel() }
        call.enqueue(object : Callback {
            override fun onFailure(call: Call, e: IOException) {
                continuation.resumeWithException(IOException("Could not reach the Matrix homeserver."))
            }

            override fun onResponse(call: Call, response: Response) {
                try {
                    val payload = response.use {
                        if (!it.isSuccessful) throw IOException("Matrix homeserver returned HTTP ${it.code}.")
                        val source = it.body?.source() ?: throw IOException("Empty Matrix response.")
                        if (source.request(MAX_RESPONSE_BYTES + 1)) throw IOException("Matrix response is too large.")
                        source.readUtf8()
                    }
                    if (!boundedDepth(payload)) throw IOException("Invalid Matrix response.")
                    continuation.resume(JSONObject(payload))
                } catch (e: Exception) {
                    continuation.resumeWithException(if (e is IOException) e else IOException("Invalid Matrix response."))
                }
            }
        })
    }

    companion object {
        private const val MAX_RESPONSE_BYTES = 512L * 1024
        private val defaultHttp = OkHttpClient.Builder()
            .callTimeout(15, TimeUnit.SECONDS)
            .build()

        fun open(homeserver: String, accessToken: String, http: OkHttpClient = defaultHttp): MatrixClient {
            val origin = homeserver.trim().toHttpUrlOrNull()
            require(origin != null && origin.isHttps && origin.username.isEmpty() && origin.password.isEmpty() &&
                origin.query == null && origin.fragment == null) {
                "Enter an HTTPS homeserver URL without credentials or a query."
            }
            val token = accessToken.trim()
            require(token.length in 1..4096 && token.all { it in '!'..'~' }) { "Enter a valid Matrix access token." }
            return MatrixClient(origin, token, http.newBuilder().followRedirects(false).followSslRedirects(false).build())
        }

        private fun validId(value: String, prefix: Char): Boolean =
            value.length in 2..1024 && value.startsWith(prefix) &&
                value.none { it.isISOControl() || it.isWhitespace() }

        private fun boundedDepth(payload: String): Boolean {
            var depth = 0
            var quoted = false
            var escaped = false
            for (char in payload) {
                if (quoted) {
                    if (escaped) escaped = false
                    else if (char == '\\') escaped = true
                    else if (char == '"') quoted = false
                } else {
                    when (char) {
                        '"' -> quoted = true
                        '{', '[' -> if (++depth > 64) return false
                        '}', ']' -> if (--depth < 0) return false
                    }
                }
            }
            return depth == 0 && !quoted
        }
    }
}
