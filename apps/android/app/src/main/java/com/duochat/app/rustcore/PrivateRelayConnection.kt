package com.duochat.app.rustcore

import com.duochat.app.data.MyServer
import com.duochat.app.data.VerifiedPrivateRelay
import com.duochat.app.signaling.newSignalingClient
import okhttp3.CacheControl
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import okhttp3.Request
import uniffi.privcord_ffi.PrivateProfileProof
import java.io.IOException
import java.util.concurrent.TimeUnit

/** One operator-supplied origin and pin, with its own connection pool and membership credential. */
internal class PrivateRelayConnection(
    private val bootstrap: String,
    private val networkId: String,
    val namespace: String,
    private val readToken: (HttpUrl) -> String?,
    private val newClient: (Boolean) -> OkHttpClient = ::newSignalingClient,
) {
    private val origin = bootstrap.substringBefore('#').toHttpUrl()
    val socketUrl = origin.toString().replaceFirst("https:", "wss:")

    init {
        require(origin.isHttps && origin.username.isEmpty() && origin.password.isEmpty() &&
            origin.encodedPath == "/" && origin.query == null && origin.fragment == null)
    }

    private fun verify(client: OkHttpClient): PrivateProfileProof {
        val (verified, proof) = readProof(client, bootstrap, networkId)
        if (verified.profileNamespace != namespace) throw IOException("Private relay profile changed")
        return proof
    }

    /** Obtain the independent, credential-free anchor proof for engine startup. Call off the UI thread. */
    fun anchorProof(tor: Boolean): PrivateProfileProof {
        val client = proofClient(strictClient(newClient(tor)), tor)
        return try {
            verify(client)
        } finally {
            client.connectionPool.evictAll()
        }
    }

    fun client(tor: Boolean, active: () -> Boolean): OkHttpClient {
        val socket = strictClient(newClient(tor))
        val proof = proofClient(socket, tor)
        return socket.newBuilder()
            .callTimeout(if (tor) 150 else 40, TimeUnit.SECONDS)
            .addInterceptor { chain ->
                val request = chain.request()
                if (request.url != origin || !active() || chain.call().isCanceled()) {
                    throw IOException("Private relay route is inactive")
                }
                verify(proof)
                if (!active() || chain.call().isCanceled()) throw IOException("Private relay route is inactive")
                val token = try {
                    readToken(origin)?.takeIf(::validPrivateRelayToken)
                } catch (_: Exception) {
                    null
                } ?: throw IOException("Private relay credential is unavailable")
                if (!active() || chain.call().isCanceled()) throw IOException("Private relay route is inactive")
                chain.proceed(request.newBuilder()
                    .header("X-PrivCord-Network", networkId)
                    .header("Authorization", "Bearer $token")
                    .build())
            }.build()
    }

    companion object {
        /** Verify a prospective profile before storing its metadata or credential. */
        fun probe(bootstrap: String, networkId: String, tor: Boolean): Pair<VerifiedPrivateRelay, PrivateProfileProof> {
            val client = proofClient(strictClient(newSignalingClient(tor)), tor)
            return try {
                readProof(client, bootstrap, networkId)
            } finally {
                client.connectionPool.evictAll()
            }
        }

        private fun strictClient(client: OkHttpClient) = client.newBuilder()
            .followRedirects(false)
            .followSslRedirects(false)
            .retryOnConnectionFailure(false)
            .build()

        private fun proofClient(client: OkHttpClient, tor: Boolean): OkHttpClient = client.newBuilder()
            .callTimeout(if (tor) 75 else 20, TimeUnit.SECONDS)
            .build()

        private fun readProof(client: OkHttpClient, bootstrap: String, networkId: String) = try {
            MyServer.verifyPrivateRelayProof(bootstrap, networkId) { url, _ ->
                val request = Request.Builder().url(url).cacheControl(CacheControl.FORCE_NETWORK).build()
                client.newCall(request).execute().use { response ->
                    if (!response.isSuccessful) return@use response.code to ""
                    val source = response.body?.source() ?: throw IOException("Missing capabilities")
                    if (source.request(MyServer.MAX_PRIVATE_PROOF_BYTES.toLong() + 1)) {
                        throw IOException("Oversized capabilities")
                    }
                    response.code to Charsets.UTF_8.newDecoder().decode(
                        java.nio.ByteBuffer.wrap(source.readByteArray()),
                    ).toString()
                }
            }
        } catch (_: Exception) {
            throw IOException("Private relay verification failed")
        }
    }

}
