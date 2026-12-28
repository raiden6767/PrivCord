package com.duochat.app.data

import kotlinx.coroutines.runBlocking
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class MatrixClientTest {
    @Test
    fun onlyRequestsAccountAndJoinedRoomMetadata() = runBlocking<Unit> {
        val requests = mutableListOf<List<String>>()
        val http = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            assertTrue(request.url.isHttps)
            assertEquals("matrix.example.test", request.url.host)
            assertEquals("Bearer test-token", request.header("Authorization"))
            assertEquals("proxy", request.url.pathSegments.first())
            assertFalse(request.url.toString().contains("test-token"))
            requests += request.url.pathSegments
            val body = when (request.url.pathSegments.last()) {
                "whoami" -> """{"user_id":"@alex:example.test"}"""
                "joined_rooms" -> """{"joined_rooms":["!room:example.test","!room:example.test","invalid"]}"""
                else -> error("Unexpected Matrix endpoint: ${request.url}")
            }
            Response.Builder().request(request).protocol(Protocol.HTTP_1_1).code(200).message("OK")
                .body(body.toResponseBody("application/json".toMediaType())).build()
        }.build()
        val client = MatrixClient.open("https://matrix.example.test/proxy", "test-token", http)

        assertEquals("@alex:example.test", client.account())
        assertEquals(listOf("!room:example.test"), client.joinedRooms())
        assertEquals(
            listOf(listOf("proxy", "_matrix", "client", "v3", "account", "whoami"),
                listOf("proxy", "_matrix", "client", "v3", "joined_rooms")),
            requests,
        )
    }

    @Test
    fun checksOnlyTheSelectedRoomsEncryptionState() = runBlocking<Unit> {
        val http = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            assertEquals("GET", request.method)
            assertEquals("Bearer test-token", request.header("Authorization"))
            assertEquals(listOf("state", "m.room.encryption"), request.url.pathSegments.takeLast(2))
            val (code, body) = when (request.url.pathSegments[4]) {
                "!room/with%:example.test" -> 200 to """{"algorithm":"m.megolm.v1.aes-sha2"}"""
                "!future:example.test" -> 200 to """{"algorithm":"m.future"}"""
                "!plain:example.test" -> 404 to """{"errcode":"M_NOT_FOUND"}"""
                "!denied:example.test" -> 403 to """{"errcode":"M_FORBIDDEN"}"""
                else -> error("Unexpected room")
            }
            Response.Builder().request(request).protocol(Protocol.HTTP_1_1).code(code).message("Matrix")
                .body(body.toResponseBody("application/json".toMediaType())).build()
        }.build()
        val client = MatrixClient.open("https://matrix.example.test", "test-token", http)

        assertEquals(MatrixRoomEncryption.MEGOLM, client.roomEncryption("!room/with%:example.test"))
        assertEquals(MatrixRoomEncryption.UNKNOWN, client.roomEncryption("!future:example.test"))
        assertEquals(MatrixRoomEncryption.STATE_MISSING, client.roomEncryption("!plain:example.test"))
        assertTrue(runCatching { client.roomEncryption("!denied:example.test") }.isFailure)
        assertTrue(runCatching { client.roomEncryption("invalid") }.isFailure)
    }

    @Test
    fun rejectsUnsafeConfigurationBeforeMakingRequests() {
        val http = OkHttpClient.Builder().addInterceptor { error("Unexpected network request") }.build()
        for (url in listOf(
            "http://example.test", "https://name:key@example.test", "https://example.test?token=x",
            "https://example.test/#elsewhere", "not a URL",
        )) {
            assertTrue(runCatching { MatrixClient.open(url, "test-token", http) }.isFailure)
        }
        assertTrue(runCatching { MatrixClient.open("https://example.test", "injected\r\nheader", http) }.isFailure)
        for (mode in listOf(TransportMode.OFFLINE_ONLY, TransportMode.BLUETOOTH_ONLY, TransportMode.PRIVATE_NETWORK)) {
            assertFalse(NetworkConfig(transportMode = mode).allowsMatrixConnection())
        }
        assertFalse(NetworkConfig(forceRelay = true).allowsMatrixConnection())
        assertFalse(NetworkConfig(torMode = true).allowsMatrixConnection())
        assertTrue(NetworkConfig(transportMode = TransportMode.INTERNET_ONLY).allowsMatrixConnection())
    }
}
