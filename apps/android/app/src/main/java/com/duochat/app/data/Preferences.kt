package com.duochat.app.data

import android.content.Context
import com.duochat.app.AppConfig
import com.duochat.app.security.LocalCrypto
import org.json.JSONArray
import org.json.JSONObject
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

data class AppSettings(
    val theme: String = "system",
    val accent: String = ACCENTS.first().second,
    /** A built-in colour theme (see Themes.kt), or "classic" for the system light/dark look with the accent picker. */
    val palette: String = CLASSIC_PALETTE,
    val notificationsEnabled: Boolean = true,
    // Off unless the person turns it on: message text on a lock screen, and in the system's notification history, is a leak.
    val notificationPreviews: Boolean = false,
    /** Local nickname the single paired friend had before multi-contact; used once to migrate it. */
    val peerNickname: String = "",
    /** The name friends see on your invite and in groups. */
    val displayName: String = "",
    /**
     * Privacy: stay group-only with people you only meet through a group. You still get their group messages
     * and they get yours, but neither of you can start a direct chat unless you swap invites yourselves.
     */
    val groupOnly: Boolean = false,
    /** People you only know from a group may send you a "request to chat" (you decide). On unless turned off. */
    val acceptRequests: Boolean = true,
    /** Relay messages for nearby phones over Bluetooth (multi-hop mesh). Off by default: it keeps Bluetooth busy. */
    val mesh: Boolean = false,
    /** Keep PrivCord running in the background (shows a small permanent notification) so messages arrive with the app closed. */
    val keepRunning: Boolean = true,
    /** Let Android check the relay opportunistically without holding a foreground service open. */
    val periodicDelivery: Boolean = false,
    val pushDelivery: Boolean = false,
    val pushEndpoint: String = "",
    val pushSecret: String = "",
    /** Panic wipe: tapping the app title three times quickly erases everything on this phone, with no questions. */
    val panicWipe: Boolean = false,
    /** Ask for fingerprint, face or the screen-lock PIN/pattern/password to open the app (when the phone has one). */
    val appLock: Boolean = true,
    /** Old per-phone mutes. They are moved into the shared engine once (muted with no end) and then cleared. */
    val mutedChats: Set<String> = emptySet(),
    val savedLocationAreas: List<String> = emptyList(),
    val bitChatEnabled: Boolean = true,
    val matrixEnabled: Boolean = true,
    val donnyConnection: DonnyConnection? = null,
    /** When a backup was last made (milliseconds), or 0. Only used by the privacy checkup. */
    val lastBackupAt: Long = 0L,
    /** The app version whose "What's new" was last shown (empty before the first run). */
    val lastSeenVersion: String = "",
    /** Look for a new version when the app starts (contacts GitHub; never done while Hide my IP or Tor is on). */
    val updateChecks: Boolean = true,
    /** "Later" on the update prompt: do not ask again before this time (milliseconds). */
    val updateSnoozedUntil: Long = 0L,
    /** The build that "Later" put off: a newer build than this is offered at once, whatever the snooze. */
    val updateSnoozedFor: Int = 0,
    val network: NetworkConfig = NetworkConfig(),
    val publicNetworkBeforePrivate: NetworkConfig? = null,
    /** PrivCord servers added with "Use my server" (address and token; what they offer is asked for again at each start). */
    val servers: List<SavedServer> = emptyList(),
) {
    val allowsPushWake: Boolean get() = network.transportMode.allowsInternet && !network.torMode
    val pushWakeEnabled: Boolean get() = pushDelivery && allowsPushWake
}

val ACCENTS: List<Pair<String, String>> = listOf(
    "Signal" to "#FFE500",
    "Plum" to "#7A3E73",
    "Pine" to "#2F6B4F",
    "Clay" to "#B4532A",
    "Rose" to "#B83A5E",
    "Slate" to "#3E4C5E",
)

internal fun AppSettings.withProfileMode(privateProfile: Boolean): AppSettings {
    val currentIsPrivate = network.transportMode == TransportMode.PRIVATE_NETWORK
    if (privateProfile == currentIsPrivate) return this
    return if (privateProfile) {
        copy(network = NetworkConfig.privateNetwork(network.torMode), publicNetworkBeforePrivate = network)
    } else {
        val restored = publicNetworkBeforePrivate
            ?: NetworkConfig(transportMode = TransportMode.OFFLINE_ONLY, torMode = network.torMode)
        copy(network = restored, publicNetworkBeforePrivate = null)
    }
}

/** Settings saved before the "bgDefaultOn" marker get the background runner switched on once; a choice made after that is kept. */
internal fun keepRunningFrom(o: JSONObject): Boolean = !o.has("bgDefaultOn") || o.optBoolean("keepRunning", true)

class SettingsRepository(context: Context) {
    private val appContext = context.applicationContext
    private val prefs = appContext.getSharedPreferences("duochat.settings.v1", Context.MODE_PRIVATE)

    /**
     * The settings (your name, the relay and TURN settings with their password, the app-lock and panic-wipe switches) are
     * kept as one value encrypted by the Android Keystore. If the Keystore cannot be used they are not kept at all: they
     * are never written as plain text.
     */
    private val crypto = runCatching { LocalCrypto(appContext, "settings") }.getOrNull()

    // One copy for the whole process: the screen and the background service read and change the same settings.
    private val _settings = synchronized(SettingsRepository) { shared ?: MutableStateFlow(load()).also { shared = it } }
    val settings: StateFlow<AppSettings> = _settings.asStateFlow()

    fun update(patch: AppSettings.() -> AppSettings) = synchronized(SettingsRepository) {
        // The stored copy could not be read at start (a Keystore hiccup): read it again before anything is written over it.
        if (loadFailed) {
            val sealed = prefs.getString(SEALED, null)
            if (sealed == null) loadFailed = false else open(sealed)?.let { _settings.value = it }
        }
        val next = _settings.value.patch()
        save(next)
        _settings.value = next
    }

    /** Persist the mode before publishing it to new engines. Call from the IO dispatcher. */
    internal fun selectProfileMode(privateProfile: Boolean): Boolean = synchronized(SettingsRepository) {
        val current = if (loadFailed) {
            prefs.getString(SEALED, null)?.let(::open) ?: return@synchronized false
        } else _settings.value
        val next = current.withProfileMode(privateProfile)
        if (next == current) return@synchronized true
        val sealed = runCatching { crypto?.encrypt(toJson(next).toString()) }.getOrNull()
            ?: return@synchronized false
        if (!prefs.edit().clear().putString(SEALED, sealed).commit()) return@synchronized false
        _settings.value = next
        true
    }

    /**
     * Erase: forgets every setting on disk and in memory. Clearing only the file left the old values (name, servers and
     * their passwords) live in this process, and the next [update] wrote them all back.
     */
    fun reset() = synchronized(SettingsRepository) {
        prefs.edit().clear().commit()
        loadFailed = false
        _settings.value = AppSettings(network = AppConfig.defaultNetworkConfig())
    }

    private fun save(s: AppSettings) {
        if (loadFailed) return
        val sealed = runCatching { crypto?.encrypt(toJson(s).toString()) }.getOrNull() ?: return
        // The older plain-text keys go in the same write that stores the encrypted copy.
        prefs.edit().clear().putString(SEALED, sealed).apply()
    }

    private fun toJson(s: AppSettings): JSONObject = JSONObject()
        .put("theme", s.theme).put("accent", s.accent).put("palette", s.palette)
        .put("notificationsEnabled", s.notificationsEnabled).put("notificationPreviews", s.notificationPreviews)
        .put("peerNickname", s.peerNickname).put("displayName", s.displayName)
        .put("groupOnly", s.groupOnly).put("acceptRequests", s.acceptRequests).put("mesh", s.mesh).put("keepRunning", s.keepRunning).put("bgDefaultOn", true)
        .put("periodicDelivery", s.periodicDelivery).put("pushDelivery", s.pushDelivery)
        .put("pushEndpoint", s.pushEndpoint).put("pushSecret", s.pushSecret)
        .put("panicWipe", s.panicWipe).put("appLock", s.appLock)
        .put("mutedChats", JSONArray(s.mutedChats.toList()))
        .put("savedLocationAreas", JSONArray(s.savedLocationAreas))
        .put("bitChatEnabled", s.bitChatEnabled).put("matrixEnabled", s.matrixEnabled)
        .put("donnyConnection", s.donnyConnection?.toJson())
        .put("lastBackupAt", s.lastBackupAt).put("lastSeenVersion", s.lastSeenVersion)
        .put("updateChecks", s.updateChecks).put("updateSnoozedUntil", s.updateSnoozedUntil).put("updateSnoozedFor", s.updateSnoozedFor)
        .put("network", s.network.toJson())
        .put("publicNetworkBeforePrivate", s.publicNetworkBeforePrivate?.toJson())
        .put("servers", MyServer.toJson(s.servers))

    private fun load(): AppSettings {
        val sealed = prefs.getString(SEALED, null)
        if (sealed != null) {
            val parsed = open(sealed) ?: if (loadFailed) open(sealed) else null
            return parsed ?: AppSettings(network = NetworkConfig.fromJson("", AppConfig.defaultNetworkConfig()))
        }
        // An older version kept each setting as plain text: read them once and keep them encrypted from now on.
        val legacy = loadLegacy()
        save(legacy)
        return legacy
    }

    /**
     * Null when the stored copy cannot be read. [loadFailed] is set when trying again later could still read it (the
     * Keystore was not ready), so it is not written over; a wrong key or a broken copy can never be read again.
     */
    private fun open(sealed: String): AppSettings? = try {
        val text = crypto?.decrypt(sealed)
        loadFailed = text == null
        text?.let { runCatching { fromJson(JSONObject(it)) }.getOrNull() }
    } catch (wrongKey: javax.crypto.AEADBadTagException) {
        loadFailed = false
        null
    } catch (error: Throwable) {
        loadFailed = true
        null
    }

    private fun fromJson(o: JSONObject): AppSettings {
        val theme = o.optString("theme", "system")
        val accent = o.optString("accent", ACCENTS.first().second)
        return AppSettings(
            theme = if (theme in setOf("system", "dark", "light")) theme else "system",
            accent = if (Regex("^#[0-9a-fA-F]{6}$").matches(accent)) accent else ACCENTS.first().second,
            palette = o.optString("palette", CLASSIC_PALETTE).let { if (it == CLASSIC_PALETTE || themeById(it) != null) it else CLASSIC_PALETTE },
            notificationsEnabled = o.optBoolean("notificationsEnabled", true),
            notificationPreviews = o.optBoolean("notificationPreviews", false),
            peerNickname = o.optString("peerNickname", "").trim().take(40),
            displayName = o.optString("displayName", "").trim().take(40),
            groupOnly = o.optBoolean("groupOnly", false),
            acceptRequests = o.optBoolean("acceptRequests", true),
            mesh = o.optBoolean("mesh", false),
            keepRunning = keepRunningFrom(o),
            periodicDelivery = o.optBoolean("periodicDelivery", false),
            pushDelivery = o.optBoolean("pushDelivery", false),
            pushEndpoint = o.optString("pushEndpoint"),
            pushSecret = o.optString("pushSecret"),
            panicWipe = o.optBoolean("panicWipe", false),
            appLock = o.optBoolean("appLock", true),
            mutedChats = o.optJSONArray("mutedChats")?.let { a -> (0 until a.length()).map { a.getString(it) }.toSet() } ?: emptySet(),
            savedLocationAreas = o.optJSONArray("savedLocationAreas")?.let { areas ->
                (0 until areas.length()).asSequence()
                    .mapNotNull { index -> locationChannelName(areas.optString(index))?.removePrefix("area-") }
                    .distinct().take(MAX_SAVED_LOCATION_AREAS).toList()
            }.orEmpty(),
            bitChatEnabled = o.optBoolean("bitChatEnabled", true),
            matrixEnabled = o.optBoolean("matrixEnabled", true),
            donnyConnection = o.optJSONObject("donnyConnection")?.let(DonnyConnection::fromJson),
            lastBackupAt = o.optLong("lastBackupAt", 0L),
            lastSeenVersion = o.optString("lastSeenVersion", ""),
            updateChecks = o.optBoolean("updateChecks", true),
            updateSnoozedUntil = o.optLong("updateSnoozedUntil", 0L),
            updateSnoozedFor = o.optInt("updateSnoozedFor", 0),
            network = NetworkConfig.fromJson(
                if (o.has("network")) (o.opt("network") as? String).orEmpty() else null,
                fallback = AppConfig.defaultNetworkConfig(),
            ),
            publicNetworkBeforePrivate = (o.opt("publicNetworkBeforePrivate") as? String)
                ?.let { NetworkConfig.fromJson(it, fallback = AppConfig.defaultNetworkConfig()) }
                ?.takeUnless { it.transportMode == TransportMode.PRIVATE_NETWORK },
            servers = MyServer.fromJson(o.optJSONArray("servers")),
        )
    }

    private fun loadLegacy(): AppSettings {
        val theme = prefs.getString("theme", "system") ?: "system"
        val accent = prefs.getString("accent", ACCENTS.first().second) ?: ACCENTS.first().second
        return AppSettings(
            theme = if (theme in setOf("system", "dark", "light")) theme else "system",
            accent = if (Regex("^#[0-9a-fA-F]{6}$").matches(accent)) accent else ACCENTS.first().second,
            palette = (prefs.getString("palette", CLASSIC_PALETTE) ?: CLASSIC_PALETTE).let { if (it == CLASSIC_PALETTE || themeById(it) != null) it else CLASSIC_PALETTE },
            notificationsEnabled = prefs.getBoolean("notificationsEnabled", true),
            notificationPreviews = prefs.getBoolean("notificationPreviews", true),
            peerNickname = (prefs.getString("peerNickname", "") ?: "").trim().take(40),
            displayName = (prefs.getString("displayName", "") ?: "").trim().take(40),
            groupOnly = prefs.getBoolean("groupOnly", false),
            mesh = prefs.getBoolean("mesh", false),
            keepRunning = true, // one-time switch-on for settings saved before the "bgDefaultOn" marker
            panicWipe = prefs.getBoolean("panicWipe", false),
            appLock = prefs.getBoolean("appLock", true),
            mutedChats = prefs.getStringSet("mutedChats", emptySet())?.toSet() ?: emptySet(),
            lastBackupAt = prefs.getLong("lastBackupAt", 0L),
            lastSeenVersion = prefs.getString("lastSeenVersion", "") ?: "",
            network = NetworkConfig.fromJson(
                prefs.getString("network", null),
                fallback = AppConfig.defaultNetworkConfig(),
            ),
        )
    }

    private companion object {
        const val SEALED = "sealed"
        @Volatile var shared: MutableStateFlow<AppSettings>? = null
        @Volatile var loadFailed = false
    }

}
