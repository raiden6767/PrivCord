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
    fun readsJoinedRoomsAndTextWithoutExposingEncryptedEvents() = runBlocking<Unit> {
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
                "messages" -> {
                    assertEquals("!room:example.test", request.url.pathSegments.dropLast(1).last())
                    assertEquals("b", request.url.queryParameter("dir"))
                    assertEquals("30", request.url.queryParameter("limit"))
                    """
                        {"chunk":[
                          {"type":"m.room.encrypted","content":{"body":"do not show"}},
                          {"type":"m.room.message","event_id":"${'$'}latest","sender":"@alex:example.test",
                           "content":{"msgtype":"m.text","body":"Second"}},
                          {"type":"m.room.message","event_id":"${'$'}first","sender":"@sam:example.test",
                           "content":{"msgtype":"m.text","body":"First","formatted_body":"<b>Ignored</b>"}},
                          {"type":"m.room.message","event_id":"${'$'}file","sender":"@sam:example.test",
                           "content":{"msgtype":"m.file","body":"attachment"}}
                        ]}
                    """.trimIndent()
                }
                else -> error("Unexpected Matrix endpoint: ${request.url}")
            }
            Response.Builder().request(request).protocol(Protocol.HTTP_1_1).code(200).message("OK")
                .body(body.toResponseBody("application/json".toMediaType())).build()
        }.build()
        val client = MatrixClient.open("https://matrix.example.test/proxy", "test-token", http)

        assertEquals("@alex:example.test", client.account())
        assertEquals(listOf("!room:example.test"), client.joinedRooms())
        val history = client.history("!room:example.test")
        assertEquals(listOf("First", "Second"), history.lines.map { it.body })
        assertEquals(1, history.encryptedCount)
        assertEquals(3, requests.size)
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
