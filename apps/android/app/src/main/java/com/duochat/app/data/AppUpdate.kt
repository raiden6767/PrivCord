package com.duochat.app.data

import org.json.JSONObject

/** What the release's `android.json` says about the newest build. */
data class UpdateInfo(val versionCode: Int, val versionName: String, val url: String, val sha256: String)

/** The pure parts of in-app updating (no network, no Android), so they can be tested. */
object AppUpdate {
    const val RELEASE_DOWNLOADS = "https://github.com/raiden6767/PrivCord2/releases/download/"
    const val BASE = RELEASE_DOWNLOADS + "Android/"
    const val INFO_URL = BASE + "android.json"
    const val TEST_INFO_URL = RELEASE_DOWNLOADS + "Android-Test/android.json"
    private val testAsset = Regex("${Regex.escape(RELEASE_DOWNLOADS)}test-[0-9a-f]{7,40}/PrivCord2-Android-(arm64-v8a|armeabi-v7a)[.]apk")
    private val checksum = Regex("^[0-9a-f]{64}$")

    fun compatibleAbi(supportedAbis: List<String>, testBuild: Boolean): String? =
        supportedAbis.firstOrNull { it == "arm64-v8a" || (testBuild && it == "armeabi-v7a") }

    /** A test build reads the separate manifest with one APK per CPU architecture. */
    fun parse(json: String, testAbi: String? = null): UpdateInfo? = runCatching {
        val manifest = JSONObject(json)
        val asset = if (testAbi == null) manifest else manifest.getJSONObject("apks").getJSONObject(testAbi)
        val info = UpdateInfo(
            manifest.getInt("versionCode"), manifest.getString("versionName"),
            asset.getString("url"), asset.getString("sha256").lowercase(),
        )
        info.takeIf { isEligible(it, testAbi) }
    }.getOrNull()

    fun isEligible(info: UpdateInfo, testAbi: String?): Boolean {
        if (info.versionCode <= 0 || info.versionName.isBlank() || !checksum.matches(info.sha256)) return false
        if (testAbi == null) return info.url == BASE + "PrivCord.apk"
        return testAsset.matchEntire(info.url)?.groupValues?.get(1) == testAbi
    }

    fun isNewer(info: UpdateInfo, currentVersionCode: Int) = info.versionCode > currentVersionCode

    /**
     * Whether to show an update that was found. "Later" puts off the build that was shown, not every build after it: a newer
     * one is offered at once, whatever is left of the snooze.
     */
    fun shouldOffer(info: UpdateInfo, snoozedUntil: Long, snoozedFor: Int, now: Long) =
        now >= snoozedUntil || info.versionCode > snoozedFor

    /** The automatic check runs at most this often (the "Check now" button always asks). */
    // Six hours, not thirty minutes: every check tells GitHub this phone is online and its address.
    const val RECHECK_MS = 6 * 60 * 60 * 1000L
    fun dueForCheck(lastCheckAt: Long, now: Long) = now - lastCheckAt >= RECHECK_MS

    /** Checks and downloads contact GitHub directly. */
    fun mayCheck(network: NetworkConfig) = network.transportMode.allowsInternet && !network.forceRelay && !network.torMode
}
