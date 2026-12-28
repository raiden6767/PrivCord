package com.duochat.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AppUpdateTest {
    private val sha = "a".repeat(64)
    private fun json(url: String = AppUpdate.BASE + "PrivCord.apk", sha: String = this.sha) =
        """{"versionCode":7,"versionName":"0.1.7","url":"$url","sha256":"$sha"}"""

    @Test
    fun `reads a good android json`() {
        val info = AppUpdate.parse(json())!!
        assertEquals(7, info.versionCode)
        assertEquals("0.1.7", info.versionName)
        assertEquals(sha, info.sha256)
    }

    @Test
    fun `refuses a file that points anywhere but our own release, or has a bad checksum`() {
        assertNull(AppUpdate.parse(json(url = "https://example.com/PrivCord.apk")))
        assertNull(AppUpdate.parse(json(url = "https://github.com/raiden6767/PrivCord2/releases/download/Android/PrivCord.apk")))
        assertNull(AppUpdate.parse(json(url = "http://github.com/raiden6767/PrivCord/releases/download/Android/PrivCord.apk")))
        assertNull(AppUpdate.parse(json(sha = "not-a-checksum")))
        assertNull(AppUpdate.parse("{}"))
        assertNull(AppUpdate.parse("not json"))
    }

    @Test
    fun `test updates select their ABI and stay on immutable PrivCord prereleases`() {
        val base = AppUpdate.RELEASE_DOWNLOADS + "test-12a83dd/"
        val arm64 = base + "PrivCord-Android-arm64-v8a.apk"
        val arm = base + "PrivCord-Android-armeabi-v7a.apk"
        val manifest = """
            {"versionCode":7,"versionName":"0.1.7","apks":{
              "arm64-v8a":{"url":"$arm64","sha256":"$sha"},
              "armeabi-v7a":{"url":"$arm","sha256":"$sha"}
            }}
        """.trimIndent()
        assertEquals(arm64, AppUpdate.parse(manifest, "arm64-v8a")?.url)
        assertEquals(arm, AppUpdate.parse(manifest, "armeabi-v7a")?.url)
        assertNull(AppUpdate.parse(manifest, "x86_64"))
        assertNull(AppUpdate.parse(manifest))
        assertNull(AppUpdate.parse(json(), "arm64-v8a"))
        assertNull(AppUpdate.parse(manifest.replace(arm64, arm), "arm64-v8a"))
        assertNull(AppUpdate.parse(manifest.replace(arm64, AppUpdate.BASE + "PrivCord.apk"), "arm64-v8a"))
        assertNull(AppUpdate.parse(manifest.replace(arm64, "$arm64?other=true"), "arm64-v8a"))
    }

    @Test
    fun `test APKs can update an ARMv7 device and stable releases retain the ARM64 feed`() {
        val supported = listOf("armeabi-v7a")
        assertEquals("armeabi-v7a", AppUpdate.compatibleAbi(supported, true))
        assertNull(AppUpdate.compatibleAbi(supported, false))
        assertEquals("arm64-v8a", AppUpdate.compatibleAbi(listOf("arm64-v8a", "armeabi-v7a"), true))
    }

    @Test
    fun `accepts the original releases versioned stable APK`() {
        val asset = AppUpdate.BASE + "PrivCord-0.1.7-${sha.take(16)}.apk"
        assertEquals(asset, AppUpdate.parse(json(url = asset))?.url)
        assertNull(AppUpdate.parse(json(url = asset.replace("0.1.7", "0.1.8"))))
    }

    @Test
    fun `only a higher version code is an update`() {
        val info = AppUpdate.parse(json())!!
        assertTrue(AppUpdate.isNewer(info, 6))
        assertFalse(AppUpdate.isNewer(info, 7))
        assertFalse(AppUpdate.isNewer(info, 8))
    }

    @Test
    fun `no check while hide my ip or tor mode is on`() {
        assertTrue(AppUpdate.mayCheck(NetworkConfig()))
        assertFalse(AppUpdate.mayCheck(NetworkConfig(forceRelay = true)))
        assertFalse(AppUpdate.mayCheck(NetworkConfig(torMode = true)))
    }

    @Test
    fun `public updates stay paused in local only and private network modes`() {
        for (mode in listOf(TransportMode.BLUETOOTH_ONLY, TransportMode.OFFLINE_ONLY, TransportMode.PRIVATE_NETWORK)) {
            assertFalse(AppUpdate.mayCheck(NetworkConfig(transportMode = mode)))
        }
        assertTrue(AppUpdate.mayCheck(NetworkConfig(transportMode = TransportMode.INTERNET_ONLY)))
    }

    @Test
    fun `the automatic check repeats at most every six hours`() {
        val t = 100_000_000L
        assertTrue(AppUpdate.dueForCheck(0L, t))
        assertFalse(AppUpdate.dueForCheck(t, t + AppUpdate.RECHECK_MS - 1))
        assertTrue(AppUpdate.dueForCheck(t, t + AppUpdate.RECHECK_MS))
    }

    @Test
    fun `later puts off one build and a newer build is offered at once`() {
        fun info(code: Int) = UpdateInfo(code, "0.1.$code", AppUpdate.BASE + "PrivCord.apk", "a".repeat(64))
        val now = 1_000L
        assertFalse(AppUpdate.shouldOffer(info(38), now + 500, 38, now))
        assertTrue(AppUpdate.shouldOffer(info(39), now + 500, 38, now))
        assertTrue(AppUpdate.shouldOffer(info(38), now - 1, 38, now))
    }
    @Test
    fun `public apk support requires arm64`() {
        assertTrue(AppUpdate.supportsPublicApk(arrayOf("arm64-v8a", "armeabi-v7a")))
        assertFalse(AppUpdate.supportsPublicApk(arrayOf("armeabi-v7a")))
        assertFalse(AppUpdate.supportsPublicApk(arrayOf("x86_64")))
    }
    @Test fun `rejects blank versions and handles wall clock rollback`() {
        assertNull(AppUpdate.parse(json().replace("0.1.7", " ")))
        assertNull(AppUpdate.parse(json().replace("\"versionCode\":7", "\"versionCode\":0")))
        assertTrue(AppUpdate.dueForCheck(2_000, 1_000))
    }
}
