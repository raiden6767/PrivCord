package com.duochat.app.rustcore

import com.duochat.app.data.IdentityChecker
import com.duochat.app.data.MyServer
import com.sun.net.httpserver.HttpsConfigurator
import com.sun.net.httpserver.HttpsServer
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.net.InetSocketAddress
import java.nio.file.Files
import java.security.KeyStore
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.TrustManagerFactory
import javax.net.ssl.X509TrustManager

class PrivateRelayConnectionTest {
    @Test
    fun tlsUpgradeReceivesTheCredentialOnlyAfterAFreshMatchingProof() {
        val directory = Files.createTempDirectory("private-relay-test").toFile()
        val previousChecker = MyServer.checker
        var server: HttpsServer? = null
        try {
            val (tls, trust) = testTls(directory)
            val relay = HttpsServer.create(InetSocketAddress("127.0.0.1", 0), 0)
            server = relay
            relay.httpsConfigurator = HttpsConfigurator(tls)
            val scope = "private-v1-" + "ab".repeat(32)
            val anchorKey = "cd".repeat(32)
            val proofMode = AtomicReference("valid")
            val proofs = LinkedBlockingQueue<Triple<String, String?, String?>>()
            val upgrades = LinkedBlockingQueue<Pair<String?, String?>>()
            val redirects = AtomicInteger()
            val tokenReads = AtomicInteger()
            val active = AtomicBoolean(true)
            relay.createContext("/identity/capabilities") { exchange ->
                val nonce = exchange.requestURI.rawQuery.substringAfter("nonce=")
                proofs.add(Triple(nonce, exchange.requestHeaders.getFirst("Authorization"),
                    exchange.requestHeaders.getFirst("X-PrivCord-Network")))
                val mode = proofMode.get()
                if (mode == "redirect") exchange.responseHeaders.set("Location", "/unexpected")
                val body = when (mode) {
                    "valid", "switch-profile" -> nonce.toByteArray()
                    "oversize" -> ByteArray(4097) { 65 }
                    else -> byteArrayOf(0xc3.toByte(), 0x28)
                }
                exchange.sendResponseHeaders(if (mode == "redirect") 302 else 200, body.size.toLong())
                exchange.responseBody.use { runCatching { it.write(body) } }
            }
            relay.createContext("/unexpected") { exchange ->
                redirects.incrementAndGet()
                exchange.sendResponseHeaders(204, -1)
                exchange.close()
            }
            relay.createContext("/") { exchange ->
                upgrades.add(exchange.requestHeaders.getFirst("Authorization") to
                    exchange.requestHeaders.getFirst("X-PrivCord-Network"))
                exchange.responseHeaders.set("Location", "/unexpected")
                exchange.sendResponseHeaders(302, -1)
                exchange.close()
            }
            relay.start()
            MyServer.checker = object : IdentityChecker {
                override fun verify(key: String, nonce: String, sig: String) = false
                override fun fingerprint(key: String) = ""
                override fun verifyPrivateProfile(key: String, nonce: String, network: String, proof: String): String? {
                    if (proofMode.get() == "switch-profile") active.set(false)
                    return scope.takeIf { key == anchorKey && network == "orchard" && nonce == proof }
                }
            }
            val origin = "https://localhost:${relay.address.port}"
            fun route(pin: String) = PrivateRelayConnection("$origin/#privcord-node=$pin", "orchard", scope, {
                assertEquals(origin.toHttpUrl(), it)
                tokenReads.incrementAndGet()
                "local-fixture-token-0123456789abcdef"
            }) { OkHttpClient.Builder().sslSocketFactory(tls.socketFactory, trust).build() }
            val route = route(anchorKey)
            val client = route.client(tor = false, active::get)
            assertEquals(302, upgrade(client, route.socketUrl))
            assertEquals(302, upgrade(client, route.socketUrl))
            val challenges = List(2) {
                val proof = checkNotNull(proofs.poll())
                assertEquals(null, proof.second)
                assertEquals(null, proof.third)
                proof.first
            }
            assertEquals(2, challenges.toSet().size)
            assertEquals(List(2) { "Bearer local-fixture-token-0123456789abcdef" to "orchard" },
                List(2) { upgrades.poll() })

            for (failure in listOf("redirect", "oversize", "malformed")) {
                proofMode.set(failure)
                assertEquals(null, upgrade(client, route.socketUrl))
                assertEquals(null, checkNotNull(proofs.poll()).second)
                assertTrue(upgrades.isEmpty())
            }
            proofMode.set("valid")
            val wrongPin = route("ef".repeat(32))
            assertEquals(null, upgrade(wrongPin.client(tor = false, active::get), wrongPin.socketUrl))
            assertEquals(null, checkNotNull(proofs.poll()).second)
            proofMode.set("switch-profile")
            assertEquals(null, upgrade(client, route.socketUrl))
            assertEquals(null, checkNotNull(proofs.poll()).second)
            assertEquals(null, upgrade(client, route.socketUrl))
            active.set(true)
            assertEquals(null, upgrade(client, "wss://localhost:${relay.address.port}/unexpected"))
            assertTrue(proofs.isEmpty())
            assertTrue(upgrades.isEmpty())
            assertEquals(2, tokenReads.get())
            assertEquals(0, redirects.get())
        } finally {
            server?.stop(0)
            MyServer.checker = previousChecker
            directory.deleteRecursively()
        }
    }

    private fun upgrade(client: OkHttpClient, url: String): Int? {
        val result = LinkedBlockingQueue<Int>()
        val socket = client.newWebSocket(Request.Builder().url(url).build(), object : WebSocketListener() {
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                result.add(response?.code ?: 0)
            }
        })
        return try {
            checkNotNull(result.poll(8, TimeUnit.SECONDS)).takeUnless { it == 0 }
        } finally {
            socket.cancel()
        }
    }

    private fun testTls(directory: File): Pair<SSLContext, X509TrustManager> {
        val storeFile = File(directory, "relay.p12")
        val password = "loopback-only"
        val binary = if (System.getProperty("os.name").startsWith("Windows")) "keytool.exe" else "keytool"
        val process = ProcessBuilder(
            File(System.getProperty("java.home"), "bin/$binary").path, "-genkeypair", "-alias", "relay",
            "-keyalg", "EC", "-dname", "CN=localhost", "-ext", "SAN=dns:localhost",
            "-validity", "2", "-storetype", "PKCS12", "-keystore", storeFile.path,
            "-storepass", password, "-noprompt",
        ).redirectErrorStream(true).start()
        check(process.waitFor(20, TimeUnit.SECONDS) && process.exitValue() == 0) {
            process.destroyForcibly()
            "Could not create the loopback TLS certificate"
        }
        val store = KeyStore.getInstance("PKCS12")
        storeFile.inputStream().use { store.load(it, password.toCharArray()) }
        val keys = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm())
        keys.init(store, password.toCharArray())
        val trusted = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm())
        trusted.init(store)
        val context = SSLContext.getInstance("TLS")
        context.init(keys.keyManagers, trusted.trustManagers, null)
        return context to trusted.trustManagers.filterIsInstance<X509TrustManager>().single()
    }
}
