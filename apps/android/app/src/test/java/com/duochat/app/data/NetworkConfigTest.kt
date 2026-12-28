package com.duochat.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class NetworkConfigTest {
    @Test
    fun publicBitChatFollowsBluetoothAndRestrictiveTransportSettings() {
        val config = NetworkConfig()
        val allowed = setOf(TransportMode.AUTOMATIC, TransportMode.OFFLINE_ONLY, TransportMode.BLUETOOTH_ONLY)
        TransportMode.entries.forEach { mode ->
            assertEquals(mode in allowed, config.copy(transportMode = mode).allowsPublicBitChat)
        }
        assertEquals(false, config.copy(bluetooth = false).allowsPublicBitChat)
        assertEquals(false, config.copy(torMode = true).allowsPublicBitChat)
    }

    @Test
    fun `tor mode survives a round trip, always relays messages, and is not written when off`() {
        val on = NetworkConfig(torMode = true, storeForward = false)
        val back = NetworkConfig.fromJson(on.toJson())
        assertTrue(back.torMode)
        assertTrue("Tor mode has no live link, so messages must go through the relays", back.relaysMessages)
        assertTrue(!NetworkConfig().toJson().contains("torMode"))
        assertTrue("messages wait on the relay unless the person turned that off", NetworkConfig().relaysMessages)
    }

    @Test
    fun `json round trip keeps stun turn and force relay`() {
        val config = NetworkConfig(
            stun = listOf("stun:stun.example.org:3478"),
            turn = listOf(TurnServer(listOf("turn:t.example.org:3478", "turns:t.example.org:5349"), "u", "p")),
            forceRelay = true,
        )
        assertEquals(config, NetworkConfig.fromJson(config.toJson()))
    }

    @Test
    fun `absent settings use defaults and unreadable settings block network routes`() {
        val fallback = NetworkConfig(stun = listOf("stun:x:1"))
        assertEquals(fallback, NetworkConfig.fromJson(null, fallback))
        val restricted = fallback.copy(transportMode = TransportMode.BLUETOOTH_ONLY, bluetooth = false)
        for (raw in listOf("", "{not json", "null", "[]", """{"transportMode":"PRIVATE_FUTURE"}""", """{"transportMode":null}""")) {
            assertEquals(restricted, NetworkConfig.fromJson(raw, fallback))
        }
    }

    @Test
    fun `offline policy round trips with a restrictive legacy mode`() {
        val offline = NetworkConfig(transportMode = TransportMode.OFFLINE_ONLY)
        val wire = org.json.JSONObject(offline.toJson())
        assertEquals("BLUETOOTH_ONLY", wire.getString("transportMode"))
        assertEquals(offline, NetworkConfig.fromJson(wire.toString()))
        wire.getJSONObject("transportPolicy").put("version", 2)
        val unsupported = NetworkConfig.fromJson(wire.toString())
        assertFalse(unsupported.transportMode.allowsInternet)
        assertFalse(unsupported.bluetooth)
    }

    @Test
    fun `private network drops inherited transport settings and blocks routes`() {
        val mixed = NetworkConfig(
            turn = listOf(TurnServer(listOf("turn:public.example"), "u", "p")),
            torMode = true,
        )
        val input = org.json.JSONObject(mixed.toJson())
            .put("transportPolicy", org.json.JSONObject().put("version", 1).put("mode", "PRIVATE_NETWORK"))
        val config = NetworkConfig.fromJson(input.toString())
        assertEquals(TransportMode.PRIVATE_NETWORK, config.transportMode)
        assertFalse(config.transportMode.allowsInternet)
        assertFalse(config.transportMode.allowsLan)
        assertFalse(config.transportMode.allowsBluetooth)
        assertFalse(config.relaysMessages)
        assertTrue(config.stun.isEmpty() && config.turn.isEmpty() && config.signaling.isEmpty())

        val wire = org.json.JSONObject(mixed.copy(transportMode = config.transportMode).toJson())
        assertEquals("BLUETOOTH_ONLY", wire.getString("transportMode"))
        assertFalse(wire.getBoolean("bluetooth"))
        assertTrue(wire.getBoolean("torMode"))
        assertEquals(config, NetworkConfig.fromJson(wire.toString()))
    }

    @Test
    fun `profile switching restores the exact public network settings`() {
        val publicNetwork = NetworkConfig(
            transportMode = TransportMode.BATTERY_SAVER,
            signaling = listOf(SignalingConfig.Relay("wss://relay.example")),
            torMode = true,
        )
        val publicSettings = AppSettings(network = publicNetwork)
        val privateSettings = publicSettings.withProfileMode(true)
        assertEquals(TransportMode.PRIVATE_NETWORK, privateSettings.network.transportMode)
        assertTrue(privateSettings.network.torMode)
        assertTrue(privateSettings.network.signaling.isEmpty())
        assertEquals(privateSettings, privateSettings.withProfileMode(true))
        assertEquals(publicSettings, privateSettings.withProfileMode(false))
        assertEquals(TransportMode.OFFLINE_ONLY,
            AppSettings(network = privateSettings.network).withProfileMode(false).network.transportMode)
    }

    @Test
    fun `invalid urls and incomplete turn entries are dropped`() {
        val parsed = NetworkConfig.fromJson(
            """{"stun":["stun:ok:1","http://bad"],"turn":[{"urls":["turn:a:1"],"credential":"x"}]}""",
        )
        assertEquals(listOf("stun:ok:1"), parsed.stun)
        assertTrue(parsed.turn.isEmpty())
    }

    @Test
    fun `matches the TypeScript parser on shared vectors`() {
        val cases = com.duochat.app.security.Vectors.all.getJSONArray("network")
        assertTrue(cases.length() >= 6)
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val raw = if (c.isNull("raw")) null else c.getString("raw")
            assertEquals(
                "case $i: $raw",
                com.duochat.app.security.CanonicalJson.of(c.getJSONObject("expected")),
                com.duochat.app.security.CanonicalJson.of(org.json.JSONObject(NetworkConfig.fromJson(raw).toJson())),
            )
        }
    }

    @Test
    fun `websocket urls are validated`() {
        assertTrue(NetworkConfig.isWsUrl("wss://relay.example"))
        assertTrue(NetworkConfig.isWsUrl("ws://127.0.0.1:8787"))
        assertEquals(false, NetworkConfig.isWsUrl("https://not-ws"))
        assertEquals(false, NetworkConfig.isWsUrl("x"))
    }

    @Test
    fun `an empty stun list is kept so stun can be disabled`() {
        assertTrue(NetworkConfig.fromJson("""{"stun":[]}""").stun.isEmpty())
    }

    @Test
    fun `list parsing accepts commas and newlines`() {
        assertEquals(
            listOf("stun:a:1", "stun:b:2"),
            NetworkConfig.parseStunList("stun:a:1, stun:b:2\nhttp://nope"),
        )
        assertEquals(listOf("turn:a:1", "turns:b:2"), NetworkConfig.parseTurnUrls("turn:a:1\nturns:b:2\nstun:c:3"))
    }

    @Test
    fun `path classification follows the candidate types`() {
        assertEquals(ConnectionPath.DIRECT_LAN, classifyConnectionPath("host", "host"))
        assertEquals(ConnectionPath.DIRECT_P2P, classifyConnectionPath("srflx", "host"))
        assertEquals(ConnectionPath.DIRECT_P2P, classifyConnectionPath("prflx", "srflx"))
        assertEquals(ConnectionPath.RELAYED, classifyConnectionPath("relay", "host"))
        assertEquals(ConnectionPath.RELAYED, classifyConnectionPath("host", "relay"))
        assertNull(classifyConnectionPath(null, "host"))
        assertEquals(ConnectionPath.RELAYED, classifyConnectionPath(null, "relay"))
        assertEquals(ConnectionPath.RELAYED, classifyConnectionPath("relay", null))
        assertNull(classifyConnectionPath("unknown", "host"))
        assertNull(classifyConnectionPath("host", ""))
    }

    @Test
    fun `undelivered messages are the ones to resend`() {
        assertTrue(needsDelivery(DeliveryState.QUEUED))
        assertTrue(needsDelivery(DeliveryState.SENT))
        assertTrue(needsDelivery(DeliveryState.FAILED))
        assertEquals(false, needsDelivery(DeliveryState.DELIVERED))
        assertEquals(false, needsDelivery(DeliveryState.READ))
    }
}
