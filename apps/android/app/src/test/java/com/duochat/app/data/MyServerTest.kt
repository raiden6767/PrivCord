package com.duochat.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class MyServerTest {
    // Taken from a running privcord-server.
    private val about = """{"name":"privcord-server","requires_token":true,"relay":{"path":"/"},"turn":{"urls":["turn:203.0.113.7:13578","turn:203.0.113.7:13579?transport=tcp"],"credentials":"/turn","ttl_secs":3600}}"""
    private val turn = """{"urls":["turn:203.0.113.7:13578","turn:203.0.113.7:13579?transport=tcp"],"username":"1795810950:48e2296c","credential":"c2VjcmV0","ttl":3600}"""

    // What the server offers is public, as on the real server; only the TURN login needs the token.
    private fun server(token: String = "tok"): Fetch = { url, given ->
        when {
            url.endsWith("/.well-known/privcord-server") -> 200 to about
            given != token -> 401 to "{}"
            url.endsWith("/turn") -> 200 to turn
            else -> 404 to "{}"
        }
    }

    @Test
    fun `candidates try https then http for a bare address`() {
        assertEquals(listOf("https://r.example.com", "http://r.example.com"), MyServer.candidates("r.example.com"))
        assertEquals(listOf("http://10.0.0.5:8787"), MyServer.candidates("http://10.0.0.5:8787/x"))
        assertEquals(listOf("https://r.example.com"), MyServer.candidates("wss://r.example.com/?a=1"))
        assertTrue(MyServer.candidates("ftp://x").isEmpty())
        assertTrue(MyServer.candidates("a b").isEmpty())
        assertTrue(MyServer.candidates("user@host").isEmpty())
    }

    @Test
    fun `plain http is never tried`() {
        var asked = false
        try {
            MyServer.discover("http://relay.example.com", "tok", { _, _ -> asked = true; 500 to "" })
            fail("expected an error")
        } catch (e: MyServerException) {
            assertEquals(MyServerException.Kind.INVALID, e.kind)
        }
        assertFalse(asked)
        assertTrue(MyServer.isPrivateHost("http://192.168.1.5:8787"))
        assertFalse(MyServer.isPrivateHost("http://8.8.8.8"))
        assertTrue(MyServer.isPrivateHost("http://localhost:8787"))
    }

    @Test
    fun `stun comes only from the plain turn address`() {
        assertEquals(listOf("stun:203.0.113.7:13578"), MyServer.stunFromTurn(listOf("turn:203.0.113.7:13578", "turn:203.0.113.7:13579?transport=tcp")))
    }

    @Test
    fun `finds the server and its login`() {
        val (saved, info) = MyServer.discover("r.example.com", "tok", server(), 1000)
        assertEquals("https://r.example.com", saved.base)
        assertEquals("1795810950:48e2296c", info.turn?.username)
        assertEquals(1000 + 3_600_000L, info.turn?.expiresAt)
        assertEquals(listOf("stun:203.0.113.7:13578"), info.stun)
    }

    @Test
    fun `says so for a missing or wrong token and an unreachable address`() {
        fun kind(token: String, fetch: Fetch): MyServerException.Kind = try {
            MyServer.discover("r.example.com", token, fetch)
            fail("expected an error"); throw IllegalStateException()
        } catch (e: MyServerException) {
            e.kind
        }
        assertEquals(MyServerException.Kind.NEEDS_TOKEN, kind("", server()))
        assertEquals(MyServerException.Kind.UNAUTHORIZED, kind("bad", server()))
        assertEquals(MyServerException.Kind.UNREACHABLE, kind("", { _, _ -> throw java.io.IOException("offline") }))
    }

    @Test
    fun `a failed refresh keeps the old login and says why`() {
        val (saved, info) = MyServer.discover("r.example.com", "tok", server(), 1000)
        val again = MyServer.refresh(saved, info, { _, _ -> throw java.io.IOException("offline") }, 2000)
        assertEquals(info.turn, again.turn)
        assertNotNull(again.error)
        assertFalse(MyServer.needsRefresh(info.copy(checkedAt = 0), 60_000))
        assertTrue(MyServer.needsRefresh(info, 3_600_000L - 60_000))
    }

    @Test
    fun `the server is laid over the settings and the saved settings stay as they were`() {
        val (saved, info) = MyServer.discover("r.example.com", "tok", server(), System.currentTimeMillis())
        val mine = NetworkConfig()
        val merged = MyServer.overlay(mine, listOf(saved to info))
        assertTrue(merged.signaling.contains(SignalingConfig.Relay(saved.relayUrl())))
        assertEquals(mine.turn.size + 1, merged.turn.size)
        assertEquals("stun:203.0.113.7:13578", merged.stun.first())
        assertEquals(NetworkConfig(), mine)
        assertEquals(mine, MyServer.overlay(mine, emptyList()))
    }

    @Test
    fun `saved servers survive a round trip and bad entries are dropped`() {
        val list = listOf(SavedServer("https://r.example.com", "t", "r.example.com"))
        assertEquals(list, MyServer.fromJson(MyServer.toJson(list)))
        assertTrue(MyServer.fromJson(null).isEmpty())
    }

    // ---- who is answering: the key is pinned when the server is added and checked before anything is sent to it ----

    private val keyA = "aa".repeat(32)
    private val keyB = "bb".repeat(32)
    private fun fp(k: String) = k.take(20).chunked(4).joinToString(" ")

    /** The real check is the Rust crypto; here a signature is "sig:<key>:<nonce>" so a test can make a good or a bad one. */
    private val checker = object : IdentityChecker {
        override fun verify(key: String, nonce: String, sig: String) = sig == "sig:$key:$nonce"
        override fun fingerprint(key: String) = fp(key)
    }

    private class Spy(val fetch: Fetch, val log: MutableList<Pair<String, String>>)

    private fun identified(key: String?, proveWith: String? = key, noIdentity: Boolean = false, token: String = "tok"): Spy {
        val log = mutableListOf<Pair<String, String>>()
        val inner = server(token)
        val fetch: Fetch = { url, given ->
            log.add(url to given)
            when {
                url.endsWith("/identity") -> if (noIdentity) 404 to "{}" else 200 to """{"key":"$key","fingerprint":"${fp(key ?: "")}"}"""
                url.contains("/identity/prove") -> {
                    val nonce = url.substringAfter("nonce=")
                    200 to """{"key":"$key","nonce":"$nonce","sig":"sig:$proveWith:$nonce"}"""
                }
                else -> inner(url, given)
            }
        }
        return Spy(fetch, log)
    }

    private fun kindOf(block: () -> Unit): MyServerException.Kind? = try {
        block(); null
    } catch (e: MyServerException) {
        e.kind
    }

    @Test
    fun `the key is pinned the first time and the token is sent only after the server proved it holds it`() {
        MyServer.checker = checker
        try {
            val spy = identified(keyA)
            val (saved, info) = MyServer.discover("r.example.com", "tok", spy.fetch, 1000)
            assertEquals(ServerIdentity(ServerIdentity.State.NEW, keyA, fp(keyA)), info.identity)
            assertEquals(keyA, saved.key)
            val proved = spy.log.indexOfFirst { it.first.contains("/identity/prove") }
            val firstWithToken = spy.log.indexOfFirst { it.second.isNotEmpty() }
            assertTrue(proved >= 0)
            assertTrue(firstWithToken > proved)
        } finally {
            MyServer.checker = null
        }
    }

    @Test
    fun `the same server is verified and a different one is refused without being sent the token`() {
        MyServer.checker = checker
        try {
            val same = identified(keyA)
            assertEquals(ServerIdentity.State.VERIFIED, MyServer.discover("r.example.com", "tok", same.fetch, 1000, keyA).second.identity?.state)
            val other = identified(keyB)
            assertEquals(MyServerException.Kind.IDENTITY_CHANGED, kindOf { MyServer.discover("r.example.com", "tok", other.fetch, 1000, keyA) })
            assertTrue(other.log.all { it.second.isEmpty() })
        } finally {
            MyServer.checker = null
        }
    }

    @Test
    fun `a server that shows the pinned key but cannot sign for it, or stops showing a key, is refused`() {
        MyServer.checker = checker
        try {
            val faker = identified(keyA, proveWith = keyB)
            assertEquals(MyServerException.Kind.IDENTITY_CHANGED, kindOf { MyServer.discover("r.example.com", "tok", faker.fetch, 1000, keyA) })
            assertTrue(faker.log.all { it.second.isEmpty() })
            val silent = identified(null, noIdentity = true)
            assertEquals(MyServerException.Kind.IDENTITY_CHANGED, kindOf { MyServer.discover("r.example.com", "tok", silent.fetch, 1000, keyA) })
        } finally {
            MyServer.checker = null
        }
    }

    @Test
    fun `the saved relay waits for a verified identity`() {
        MyServer.checker = null
        val saved = SavedServer("https://r.example.com", "tok", "Relay", keyA)
        val config = NetworkConfig()
        assertEquals(config, MyServer.overlay(config, listOf(saved to null)))
        assertEquals(MyServerException.Kind.IDENTITY_CHANGED, kindOf {
            MyServer.discover(saved.base, saved.token, identified(keyA).fetch, 1000, keyA)
        })
    }

    @Test
    fun `an older server with no identity still works and is shown as unverified`() {
        MyServer.checker = checker
        try {
            val old = identified(null, noIdentity = true)
            val (saved, info) = MyServer.discover("r.example.com", "tok", old.fetch, 1000)
            assertEquals(ServerIdentity.State.UNVERIFIED, info.identity?.state)
            assertEquals("", saved.key)
        } finally {
            MyServer.checker = null
        }
    }

    @Test
    fun `a pinned relay stays in use when only a refresh failed`() {
        MyServer.checker = checker
        try {
            val (saved, info) = MyServer.discover("r.example.com", "tok", identified(keyA).fetch, 1000, keyA)
            val failed = MyServer.refresh(saved, info, { _, _ -> throw java.io.IOException("offline") }, 2000)
            assertNotNull(failed.error)
            val merged = MyServer.overlay(NetworkConfig(), listOf(saved to failed), 3000)
            assertTrue(merged.signaling.contains(SignalingConfig.Relay(saved.relayUrl())))
            // Not for ever: a server not proved for the recheck period is left out.
            val stale = MyServer.overlay(NetworkConfig(), listOf(saved to failed), 1000 + MyServer.RECHECK_MS)
            assertFalse(stale.signaling.contains(SignalingConfig.Relay(saved.relayUrl())))
        } finally {
            MyServer.checker = null
        }
    }

    @Test
    fun `a refresh that finds a different server marks it changed and nothing of it is used`() {
        MyServer.checker = checker
        try {
            val saved = SavedServer("https://r.example.com", "tok", "r.example.com", keyA)
            val info = MyServer.refresh(saved, null, identified(keyB).fetch, 5000)
            assertEquals(ServerIdentity.State.CHANGED, info.identity?.state)
            assertEquals(null, info.turn)
            val merged = MyServer.overlay(NetworkConfig(), listOf(saved to info))
            assertFalse(merged.signaling.contains(SignalingConfig.Relay(saved.relayUrl())))
            assertEquals(NetworkConfig().turn.size, merged.turn.size)
        } finally {
            MyServer.checker = null
        }
    }

    @Test
    fun `a pinned key survives a round trip and junk keys are dropped`() {
        val list = listOf(SavedServer("https://r.example.com", "t", "r.example.com", keyA))
        assertEquals(list, MyServer.fromJson(MyServer.toJson(list)))
        val junk = org.json.JSONArray("""[{"base":"https://b.example","token":"","name":"b","key":"not a key"}]""")
        assertEquals("", MyServer.fromJson(junk).first().key)
    }
}
