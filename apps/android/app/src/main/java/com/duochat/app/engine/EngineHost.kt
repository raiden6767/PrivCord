package com.duochat.app.engine

import android.app.Application
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import com.duochat.app.data.SettingsRepository
import com.duochat.app.data.TransportMode
import com.duochat.app.rustcore.PrivateProfileCatalog
import com.duochat.app.rustcore.resolvePrivateProfile
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.channelFlow
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/**
 * Where the running chat engine lives. It belongs to the process, not to the screen: when the screen is closed with
 * "Keep running in the background" on, the engine (links, relays, Bluetooth mesh) keeps going, and the next screen
 * picks it up again instead of starting over.
 */
object EngineHost {
    @Volatile var engine: ChatEngineApi? = null
        private set
    private var startJob: Job? = null
    private var stopJob: Job? = null
    @Volatile internal var switchingProfile = false
    private val shutdownScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    @Volatile private var scope: CoroutineScope? = null
    private var networkWatching = false
    private val discoveryRetry = Channel<Unit>(Channel.CONFLATED)

    // Activity, service, JobService, and notification actions change ownership on the main thread.
    @Volatile private var startedScreens = 0
    val screenStarted get() = startedScreens > 0
    private var replies = 0
    private var runnerOwner: Any? = null
    private var activeChecks = 0
    private var lastBackgroundRecovery: Long? = null
    private const val BACKGROUND_RECOVERY_MS = 5 * 60_000L
    // A rotation or a quick trip out of the app closes the screen for a moment: the engine waits before it stops.
    @Volatile private var idleStop: Job? = null
    private const val SCREEN_GRACE_MS = 60_000L

    fun startRunner(app: Application, owner: Any) {
        runnerOwner = owner
        if (!switchingProfile) ensureStarted(app)
    }

    /** A late destroy from an older service instance must not release the current one's engine. */
    fun stopRunner(app: Application, owner: Any? = null) {
        if (owner != null && runnerOwner !== owner) return
        runnerOwner = null
        stopIfIdle(app)
    }

    fun beginBackgroundCheck(app: Application): Boolean {
        if (switchingProfile || screenStarted || activeChecks > 0 || !allowsBackgroundChecks(app)) return false
        val failed = engine?.state?.value?.phase == com.duochat.app.data.EnginePhase.ERROR
        // A runner which failed during startup cannot deliver messages; give periodic checks a bounded recovery path.
        if (runnerOwner != null && !failed) return false
        if (failed) {
            val now = android.os.SystemClock.elapsedRealtime()
            if (lastBackgroundRecovery?.let { now - it < BACKGROUND_RECOVERY_MS } == true) return false
            lastBackgroundRecovery = now
            stop()
        }
        ensureStarted(app)
        activeChecks++
        return true
    }

    fun finishBackgroundCheck(app: Application) {
        activeChecks--
        stopIfIdle(app)
    }

    fun screenOpened() {
        idleStop?.cancel()
        idleStop = null
        startedScreens++
        if (startedScreens == 1) {
            BackgroundPolicy.setForeground(true)
            engine?.onPingPolicyChanged()
        }
    }

    fun screenClosed(app: Application) {
        startedScreens--
        if (screenStarted) return
        BackgroundPolicy.setForeground(false)
        idleStop?.cancel()
        idleStop = shutdownScope.launch {
            delay(SCREEN_GRACE_MS)
            withContext(Dispatchers.Main.immediate) {
                idleStop = null
                stopIfIdle(app)
            }
        }
    }

    fun stopIfIdle(app: Application) {
        val running = runnerOwner != null && SettingsRepository(app).settings.value.keepRunning
        // Inside the grace period after the screen closed, the grace timer decides (a check or a reply ending then must not stop it early).
        if (!screenStarted && idleStop?.isActive != true && replies == 0 && !running && !(activeChecks > 0 && allowsBackgroundChecks(app))) stop()
    }

    private fun allowsBackgroundChecks(app: Application): Boolean = SettingsRepository(app).settings.value.let {
        it.keepRunning || it.periodicDelivery || it.pushWakeEnabled
    }

    suspend fun reply(app: Application, conversation: String, text: String) = withContext(Dispatchers.Main.immediate) {
        if (switchingProfile || SettingsRepository(app).settings.value.network.transportMode == TransportMode.PRIVATE_NETWORK) {
            return@withContext Result.failure<Unit>(IllegalStateException("Open PrivCord to reply in a private profile."))
        }
        replies++
        var allowSendWindow = false
        try {
            val running = ensureStarted(app)
            startJob?.join()
            running.send(conversation, text).also { result ->
                // A background reply needs time to reach the relay even if Android stopped the runner.
                allowSendWindow = result.isSuccess && !screenStarted
            }
        } finally {
            if (allowSendWindow) shutdownScope.launch {
                delay(30_000L)
                withContext(Dispatchers.Main.immediate) { finishReply(app) }
            } else finishReply(app)
        }
    }

    private fun finishReply(app: Application) {
        replies--
        stopIfIdle(app)
    }

    /** Whether the phone has a network at all (from the default-network callback; true until it says otherwise). */
    @Volatile var online: Boolean = true

    /** Wi-Fi or similar: pings cost less there (see `pingSecondsFor`). */
    @Volatile var unmetered: Boolean = false
        private set

    /** A fresh scope for a new engine (same dispatcher the screen's scope used). */
    fun newScope(): CoroutineScope {
        scope?.cancel()
        return CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate + survive).also { scope = it }
    }

    /**
     * An error in one piece of the engine's background work (one event, one link) must not close the whole app: it is
     * written down (shown on the next launch, to copy) and the rest keeps running.
     */
    @Volatile var app: Application? = null
    private val survive = CoroutineExceptionHandler { _, error ->
        android.util.Log.e("EngineHost", "background error", error)
        app?.let { com.duochat.app.CrashLog.record(it, error, "engine (app kept running)", fatal = false) }
    }

    /**
     * Starts the chat engine for this process (the screen and the background service share it). Returns the one that
     * is already running, if any.
     */
    @Synchronized
    fun ensureStarted(app: Application): ChatEngineApi {
        engine?.let { return it }
        val settings = com.duochat.app.data.SettingsRepository(app)
        val s = settings.settings.value
        val newScope = newScope()
        val closing = stopJob
        val startedDuringSwitch = switchingProfile
        val profile = newScope.async(Dispatchers.IO) {
            closing?.join()
            runCatching {
                check(!startedDuringSwitch && !switchingProfile) { "A profile switch is in progress." }
                resolvePrivateProfile(PrivateProfileCatalog(app).read(), settings.settings.value.network.transportMode)
            }
        }
        val rust = com.duochat.app.rustcore.RustChatEngine(
            app = app,
            scope = newScope,
            conversationId = com.duochat.app.AppConfig.conversationId,
            loadPrivateProfile = { profile.await().getOrThrow() },
            currentNetworkConfig = {
                val now = settings.settings.value
                com.duochat.app.data.MyServer.overlay(
                    now.network,
                    now.servers.map { it to com.duochat.app.data.MyServerState.get(it.base) },
                )
            },
            publicDisplayName = { settings.settings.value.displayName },
            legacyMuted = { settings.settings.value.mutedChats },
            clearLegacyMuted = { settings.update { copy(mutedChats = emptySet()) } },
            onNotify = { notice ->
                val now = settings.settings.value
                // Also while it runs only for a reply from a notification: a message taken in then is delivered and gone from
                // the relay, so without a notification nobody would know it came.
                if (now.network.transportMode != TransportMode.PRIVATE_NETWORK &&
                    (screenStarted || idleStop?.isActive == true || replies > 0 || now.keepRunning && runnerOwner != null || activeChecks > 0 && allowsBackgroundChecks(app))
                ) {
                    com.duochat.app.notifications.DuoNotifications.showNotice(app, notice, now)
                }
            },
            initialGroupOnly = s.groupOnly,
        )
        // Every action a person takes is written to the diagnostic log on its way in.
        val created: ChatEngineApi = LoggedEngine(rust)
        // The Rust crypto checks who a server is (its key is pinned when it is added).
        com.duochat.app.data.MyServer.checker = com.duochat.app.data.RustIdentityChecker
        engine = created
        startJob = newScope.launch {
            closing?.join()
            if (settings.settings.value.mesh) created.setMeshEnabled(true)
            created.start()
        }
        // The servers added with "Use my server": asked again when a login is about to run out.
        newScope.launch(kotlinx.coroutines.Dispatchers.IO) {
            val selection = profile.await()
            if (selection.isFailure || selection.getOrNull() != null) return@launch
            var retryFailures = false
            while (true) {
                // Tor mode: this phone makes no direct request to anyone (the relay sockets go through Tor; this HTTP call
                // does not), so what a server offers is not asked for. Pinned servers still require a current proof.
                val current = settings.settings.value
                val servers = if (current.network.torMode || !current.network.transportMode.allowsInternet) {
                    emptyList()
                } else current.servers
                // Publish each result as it arrives. The settings cap the number of probes.
                channelFlow {
                    for (server in servers) {
                        val before = com.duochat.app.data.MyServerState.get(server.base)
                        if (!com.duochat.app.data.MyServer.needsRefresh(before) && !(retryFailures && before?.error != null)) continue
                        launch {
                            val policy = settings.settings.value.network
                            if (policy.torMode || !policy.transportMode.allowsInternet) return@launch
                            val after = com.duochat.app.data.MyServer.refresh(server, before, { url, token ->
                                val latestPolicy = settings.settings.value.network
                                check(!latestPolicy.torMode && latestPolicy.transportMode.allowsInternet)
                                com.duochat.app.data.MyServer.httpGet(url, token)
                            })
                            send(server to after)
                        }
                    }
                }.collect { (server, after) ->
                    val latest = settings.settings.value
                    if (latest.network.torMode || !latest.network.transportMode.allowsInternet || server !in latest.servers) return@collect
                    com.duochat.app.data.MyServerState.set(server.base, after)
                    // A server added before it had an identity (or by an older app) is pinned the first time it proves one.
                    val id = after.identity
                    if (after.error == null && id != null && id.key.isNotEmpty() &&
                        (server.key.isEmpty() || (after.capabilitiesVerified && !server.capabilitiesRequired))
                    ) {
                        settings.update {
                            copy(servers = this.servers.map {
                                if (it == server) {
                                    it.copy(key = id.key, capabilitiesRequired = it.capabilitiesRequired || after.capabilitiesVerified)
                                } else it
                            })
                        }
                    }
                    created.reloadNetwork()
                }
                retryFailures = withTimeoutOrNull(5 * 60_000L) {
                    discoveryRetry.receive()
                    true
                } ?: false
                // Screen closed or quiet for a while: let the relay sockets ping slower.
                engine?.onPingPolicyChanged()
            }
        }
        watchNetwork(app)
        BackgroundPolicy.watch(app)
        // Weekly automatic backups (when turned on): checked a minute after start and then every few hours, with the
        // screen open or only the background service running.
        newScope.launch(Dispatchers.IO) {
            val selection = profile.await()
            if (selection.isFailure || selection.getOrNull() != null) return@launch
            kotlinx.coroutines.delay(60_000)
            while (true) {
                if (settings.settings.value.network.transportMode != TransportMode.PRIVATE_NETWORK) {
                    runCatching { com.duochat.app.data.AutoBackup.runIfDue(app, { p -> created.exportBackup(p) }) }
                }
                kotlinx.coroutines.delay(6L * 3600 * 1000)
            }
        }
        return created
    }

    /** Stops the engine and everything it launched. */
    fun stop() {
        val running = engine ?: return
        val starting = startJob
        val closing = stopJob
        engine = null
        startJob = null
        starting?.cancel()
        running.stop()
        scope?.cancel()
        scope = null
        stopJob = shutdownScope.launch {
            closing?.join()
            starting?.join()
            running.awaitStopped()
        }
    }

    /** Wait for the previous engine and any in-flight native startup to release local storage. */
    suspend fun awaitStopped() {
        stopJob?.join()
    }

    /** A new network is a reason to retry signaling now instead of waiting out the backoff. Registered once per process. */
    @Synchronized
    fun watchNetwork(app: Application) {
        if (networkWatching) return
        runCatching {
            app.getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
                private val route = DefaultNetworkTransition<Network>()

                override fun onAvailable(network: Network) {
                    val changed = route.available(network)
                    online = true
                    BackgroundPolicy.refresh()
                    if (changed) {
                        Diag.log("net", "default network changed", "")
                        discoveryRetry.trySend(Unit)
                        scope?.launch { engine?.onNetworkAvailable() }
                    }
                }

                override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
                    val validated = caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
                    val wifi = caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
                    val notMetered = caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
                    val change = route.capabilities(network, validated, wifi, notMetered) ?: return
                    val kind = when {
                        wifi -> "wifi"
                        caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "mobile data"
                        caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "ethernet"
                        else -> "other"
                    }
                    unmetered = notMetered
                    Diag.log("net", "network capabilities", "kind=$kind validated=$validated")
                    if (change.restored) discoveryRetry.trySend(Unit)
                    scope?.launch {
                        if (change.restored) engine?.onNetworkAvailable()
                        else if (change.transferChanged) engine?.onTransferNetworkChanged()
                        if (change.meteringChanged) engine?.onPingPolicyChanged(forceFaster = true)
                    }
                }

                override fun onLost(network: Network) {
                    if (!route.lost(network)) return
                    Diag.log("net", "network lost", "")
                    online = false
                    unmetered = false
                    BackgroundPolicy.refresh()
                    scope?.launch { engine?.onNetworkAvailable() }
                }
            })
            networkWatching = true
        }.onFailure { Diag.log("net", "network callback registration failed", "") }
    }
}

/** Android can report a late loss for the old default after handing over to the new one. */
internal class DefaultNetworkTransition<T : Any> {
    internal data class Change(val restored: Boolean, val transferChanged: Boolean, val meteringChanged: Boolean)

    private var current: T? = null
    private var wasConnected = false
    private var validated: Boolean? = null
    private var wifi: Boolean? = null
    private var unmetered: Boolean? = null

    private fun clearCapabilities() {
        validated = null
        wifi = null
        unmetered = null
    }

    fun available(network: T): Boolean {
        if (current == network) return false
        val changed = wasConnected
        current = network
        wasConnected = true
        clearCapabilities()
        return changed
    }

    fun lost(network: T): Boolean {
        if (network != current) return false
        current = null
        clearCapabilities()
        return true
    }

    /** Only the active network can change policy; a duplicate callback should not reopen sockets. */
    fun capabilities(network: T, online: Boolean, wifiNow: Boolean, unmeteredNow: Boolean): Change? {
        if (network != current) return null
        val validationChanged = online != validated
        val transferChanged = validationChanged || wifiNow != wifi
        val meteringChanged = unmeteredNow != unmetered
        if (!transferChanged && !meteringChanged) return null
        val restored = validated == false && online
        validated = online
        wifi = wifiNow
        unmetered = unmeteredNow
        return Change(restored, transferChanged, meteringChanged)
    }
}
