package com.duochat.app.ui

import android.app.Application
import android.content.Intent
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import androidx.room.Room
import com.duochat.app.AppConfig
import com.duochat.app.data.AppSettings
import com.duochat.app.data.ChatState
import com.duochat.app.data.MessageStore
import com.duochat.app.data.SettingsRepository
import com.duochat.app.data.TransportMode
import com.duochat.app.data.MAX_SAVED_LOCATION_AREAS
import com.duochat.app.data.locationChannelName
import com.duochat.app.data.local.DuoDatabase
import com.duochat.app.engine.EngineHost
import com.duochat.app.engine.SearchHit
import com.duochat.app.notifications.BackgroundCheck
import com.duochat.app.notifications.DuoBackgroundService
import com.duochat.app.notifications.DuoNotifications
import com.duochat.app.rustcore.PrivateProfileCatalog
import com.duochat.app.rustcore.validPrivateRelayToken
import com.duochat.app.security.AndroidIdentityManager
import com.duochat.app.security.LOCAL_ID
import com.duochat.app.security.LocalCrypto
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class AppViewModel(application: Application) : AndroidViewModel(application) {
    private val settingsRepository = SettingsRepository(application)
    private val identityManager = AndroidIdentityManager(application)
    private val privateCatalog = PrivateProfileCatalog(application)
    private val _privateNetworks = MutableStateFlow(PrivateNetworksState())
    internal val privateNetworks = _privateNetworks.asStateFlow()

    internal fun refreshPrivateNetworks() = changePrivateNetworks()

    internal fun addPrivateNetwork(address: String, network: String, token: String) {
        changePrivateNetworks {
            require(validPrivateRelayToken(token)) { "Enter the membership token from your relay operator." }
            val tor = settings.value.network.torMode
            withContext(Dispatchers.IO) {
                privateCatalog.provision(address.trim(), network.trim(), token, tor)
            }
            "Relay saved. Choose Switch next to its name."
        }
    }

    internal fun selectPrivateNetwork(namespace: String?) {
        changePrivateNetworks {
            EngineHost.switchingProfile = true
            val previous = settings.value
            stopEngine()
            try {
                withContext(NonCancellable) {
                    EngineHost.awaitStopped()
                    withContext(Dispatchers.IO) {
                        check(privateCatalog.select(namespace)) {
                            "Could not select that profile. Check the saved membership token and try again."
                        }
                        check(settingsRepository.selectProfileMode(namespace != null)) {
                            "Could not save the connection mode. Select the profile again to retry."
                        }
                    }
                }
                null
            } finally {
                EngineHost.switchingProfile = false
                val app = getApplication<Application>()
                DuoNotifications.reconcilePrivacy(app, previous, settings.value)
                // Android notification routes carry public conversation IDs.
                DuoNotifications.clearProfileNotices(app)
                _notificationChat.value = null
                BackgroundCheck.reconcile(app)
                startEngine()
            }
        }
    }

    private fun changePrivateNetworks(operation: suspend () -> String? = { null }) {
        if (_privateNetworks.value.busy) return
        _privateNetworks.value = _privateNetworks.value.copy(busy = true, message = null, failed = false)
        viewModelScope.launch {
            var message: String? = null
            var failed = false
            try {
                message = operation()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                message = error.message ?: "Could not update private networks."
                failed = true
            } finally {
                val selection = withContext(NonCancellable + Dispatchers.IO) { privateCatalog.read() }
                _privateNetworks.value = PrivateNetworksState(
                    selection = selection,
                    loaded = true,
                    busy = false,
                    message = message,
                    failed = failed,
                )
            }
        }
    }

    // No destructive fallback: a missing migration must fail loudly instead of silently wiping every message.
    private val database by lazy {
        Room.databaseBuilder(application, DuoDatabase::class.java, "duochat.db")
            .addMigrations(
                DuoDatabase.MIGRATION_1_2, DuoDatabase.MIGRATION_2_3, DuoDatabase.MIGRATION_3_4, DuoDatabase.MIGRATION_4_5, DuoDatabase.MIGRATION_5_6, DuoDatabase.MIGRATION_6_7,
            )
            .build()
    }

    private val killSwitchExecutor by lazy {
        com.duochat.app.security.KillSwitchExecutor(
            application,
            AppConfig.conversationId,
        ) { database }
    }

    private val _killSwitchReport =
        MutableStateFlow<com.duochat.app.security.KillSwitchReport?>(null)
    val killSwitchReport: StateFlow<com.duochat.app.security.KillSwitchReport?> =
        _killSwitchReport.asStateFlow()

    val settings: StateFlow<AppSettings> = settingsRepository.settings

    private val _chat = MutableStateFlow<ChatState?>(null)
    val chat: StateFlow<ChatState?> = _chat.asStateFlow()

    // The engine lives in the process (EngineHost), so it can outlive this screen when it is asked to keep running.
    private val engine get() = EngineHost.engine
    private var stateJob: Job? = null
    private var visible = false
    private var openChat: String? = null

    /** Set when the last run crashed; the screen tells the user and offers the details to copy. */
    private val _crash = MutableStateFlow<CrashNotice?>(null)
    val crash: StateFlow<CrashNotice?> = _crash.asStateFlow()

    class CrashNotice(val details: String, val radioTurnedOff: Boolean, val survived: Boolean = false)

    /** Set while the engine waits for the crash dialog to be answered (see init). */
    private var held = false

    fun dismissCrash() {
        _crash.value = null
        com.duochat.app.CrashLog.clear(getApplication())
        if (held) {
            held = false
            startForScreen()
        }
    }

    init {
        // A crash in Bluetooth, or any crash while starting, would happen again on this launch: Bluetooth and the mesh
        // go off first (before the engine starts them), so the app always opens again.
        com.duochat.app.CrashLog.take(application)?.let { report ->
            val s = settingsRepository.settings.value
            val radioOn = s.mesh || s.network.bluetooth
            val turnOff = radioOn && (report.radio || report.atStartup)
            if (turnOff) settingsRepository.update { copy(mesh = false, network = network.copy(bluetooth = false)) }
            _crash.value = CrashNotice(report.details, turnOff, report.survived)
            // A crash at start-up would likely close the app again within seconds, before the details can be copied:
            // the engine waits until the dialog is answered.
            held = report.atStartup && engine == null
        }
        EngineHost.watchNetwork(application)
    }

    fun onScreenStarted() {
        EngineHost.screenOpened()
        if (!held) startForScreen()
    }

    private fun startForScreen() {
        val app = getApplication<Application>()
        if (stateJob == null) attachEngine()
        engine?.setOpenChat(openChat)
        BackgroundCheck.reconcile(app)
        if (settingsRepository.settings.value.keepRunning) DuoBackgroundService.start(app)
    }

    fun onScreenStopped() {
        setVisible(false)
        engine?.setOpenChat(null)
        stateJob?.cancel()
        stateJob = null
        EngineHost.screenClosed(getApplication())
    }

    /** Picks up the engine that kept running after the last screen closed, or starts one. */
    private fun attachEngine() {
        val running = engine
        if (running == null) {
            startEngine()
            return
        }
        stateJob = viewModelScope.launch { running.state.collect { _chat.value = it } }
    }

    /** First run / restore: derive the identity from the 12-word phrase, then start the engine. */
    fun createIdentity(phrase: String, passphrase: String, onResult: (Result<Unit>) -> Unit) {
        viewModelScope.launch {
            val result = runCatching {
                kotlinx.coroutines.withContext(Dispatchers.Default) {
                    val running = engine ?: throw IllegalStateException("The engine is not ready yet.")
                    running.recoverIdentity(phrase, passphrase).getOrThrow()
                }
                Unit
            }
            onResult(result)
            if (result.isSuccess) startEngine()
        }
    }

    /* ---- linking another device of the account ---- */

    fun startDeviceLink(onResult: (Result<String>) -> Unit) {
        viewModelScope.launch { onResult(engine?.startDeviceLink() ?: Result.failure(IllegalStateException("Chat is not ready yet."))) }
    }

    fun startScanLinkOffer(name: String, onResult: (Result<String>) -> Unit) {
        viewModelScope.launch { onResult(engine?.startScanLinkOffer(name) ?: Result.failure(IllegalStateException("Chat is not ready yet."))) }
    }

    fun submitLinkCode(digits: String, onResult: (Result<Boolean>) -> Unit) {
        viewModelScope.launch { onResult(engine?.submitLinkCode(digits) ?: Result.failure(IllegalStateException("Chat is not ready yet."))) }
    }

    fun hostScannedLink(code: String, onResult: (Result<Unit>) -> Unit) {
        viewModelScope.launch { onResult(engine?.hostScannedLink(code) ?: Result.failure(IllegalStateException("Chat is not ready yet."))) }
    }

    fun joinDeviceLink(code: String, name: String, onResult: (Result<Unit>) -> Unit) {
        viewModelScope.launch { onResult(engine?.joinDeviceLink(code, name) ?: Result.failure(IllegalStateException("Chat is not ready yet."))) }
    }

    fun confirmDeviceLink(accept: Boolean) {
        viewModelScope.launch { engine?.confirmDeviceLink(accept) }
    }

    fun cancelDeviceLink() {
        engine?.cancelDeviceLink()
    }

    fun deviceRemoval(action: com.duochat.app.data.DeviceRemoval, onResult: (Result<Unit>) -> Unit) {
        viewModelScope.launch { onResult(engine?.deviceRemoval(action) ?: Result.failure(IllegalStateException("Chat is not ready yet."))) }
    }

    /** This phone was linked to an account on another device: start again as that account. */
    fun onDeviceLinked() {
        startEngine()
    }

    /** (Re)starts the chat engine. Also used by the "Try again" button. */
    fun startEngine() {
        stopEngine()
        val delivery = settingsRepository.settings.value
        if (!EngineHost.screenStarted && !(delivery.keepRunning || delivery.periodicDelivery || delivery.pushWakeEnabled)) return
        // The same starter the background service uses, so either can bring the engine up.
        val created = EngineHost.ensureStarted(getApplication())
        if (visible) created.setVisible(true)
        stateJob = viewModelScope.launch {
            created.state.collect { _chat.value = it }
        }
    }

    private fun stopEngine() {
        stateJob?.cancel()
        stateJob = null
        EngineHost.stop()
        _chat.value = null
    }

    fun setVisible(isVisible: Boolean) {
        visible = isVisible
        engine?.setVisible(isVisible)
    }

    fun setOpenChat(conversationId: String?) {
        openChat = conversationId
        engine?.setOpenChat(conversationId)
    }

    private val _locked = MutableStateFlow(false)

    /** True while the app lock covers the app. */
    val locked: StateFlow<Boolean> = _locked.asStateFlow()
    private var leftAt = 0L

    /** The screen left the foreground. */
    fun onLeft() {
        leftAt = System.currentTimeMillis()
    }

    /** The screen came (back) to the foreground: lock if the lock is on and the app was away long enough. */
    fun onEntered() {
        val lock = com.duochat.app.security.AppLock.shouldLock(
            enabled = settingsRepository.settings.value.appLock,
            available = com.duochat.app.security.AppLock.available(getApplication()),
            leftAt = leftAt,
            now = System.currentTimeMillis(),
        )
        if (lock) _locked.value = true
    }

    fun unlock() {
        _locked.value = false
    }

    fun updateSettings(patch: AppSettings.() -> AppSettings) {
        val before = settingsRepository.settings.value
        settingsRepository.update {
            val next = patch()
            if ((network.transportMode == TransportMode.PRIVATE_NETWORK) !=
                (next.network.transportMode == TransportMode.PRIVATE_NETWORK)) return@update this
            if (next.network.torMode && next.pushDelivery) {
                next.copy(pushDelivery = false, periodicDelivery = true, pushEndpoint = "", pushSecret = "")
            } else next
        }
        val after = settingsRepository.settings.value
        if (after.network != before.network || after.servers != before.servers) engine?.reloadNetwork()
        if (after.displayName != before.displayName) engine?.onOwnNameChanged()
        if (after.groupOnly != before.groupOnly) engine?.setGroupOnly(after.groupOnly)
        if (after.acceptRequests != before.acceptRequests) engine?.setAcceptRequests(after.acceptRequests)
        if (after.mesh != before.mesh) engine?.setMeshEnabled(after.mesh)
        val app = getApplication<Application>()
        com.duochat.app.engine.BatteryTest.deliveryChanged(app, before, after)
        if (before.pushDelivery && !after.pushDelivery) {
            runCatching { com.duochat.app.notifications.PrivCordPushService.unregister(app) }
        }
        DuoNotifications.reconcilePrivacy(app, before, after)
        if (after.keepRunning != before.keepRunning || after.periodicDelivery != before.periodicDelivery ||
            after.pushWakeEnabled != before.pushWakeEnabled || after.notificationsEnabled != before.notificationsEnabled) {
            BackgroundCheck.reconcile(app)
            EngineHost.stopIfIdle(app)
        }
        if (after.keepRunning != before.keepRunning) {
            if (after.keepRunning) DuoBackgroundService.start(app) else DuoBackgroundService.stop(app)
        }
    }

    fun togglePin(conversationId: String) {
        viewModelScope.launch { engine?.togglePin(conversationId) }
    }

    fun markChatRead(conversationId: String) {
        viewModelScope.launch { engine?.markChatRead(conversationId) }
    }

    suspend fun chatTool(action: String, id: String, value: String): Result<String> =
        engine?.chatTool(action, id, value) ?: Result.failure(IllegalStateException("Chat is not ready."))

    fun queueChatTool(action: String, id: String, value: String, done: (Result<String>) -> Unit) =
        withEngine(done) { it.chatTool(action, id, value) }

    fun syncNow(onResult: (Result<Unit>) -> Unit) = withEngine(onResult) { it.syncNow() }

    fun setSilent(conversationId: String, silent: Boolean) {
        viewModelScope.launch { engine?.setSilent(conversationId, silent) }
    }

    suspend fun messageReceiptsJson(messageId: String): String = engine?.messageReceiptsJson(messageId) ?: "[]"

    fun setArchived(conversationId: String, archived: Boolean, onResult: (Result<Unit>) -> Unit) =
        withEngine(onResult) { it.setArchived(conversationId, archived) }

    fun setMuteUntil(conversationId: String, untilMs: Long) {
        viewModelScope.launch { engine?.setMuteUntil(conversationId, untilMs) }
    }

    fun setQuietHours(enabled: Boolean, from: Int, to: Int) {
        viewModelScope.launch { engine?.setQuietHours(enabled, from, to) }
    }

    suspend fun insight(name: String, inputJson: String): String = engine?.insight(name, inputJson) ?: "[]"

    suspend fun diagnosticsJson(appJson: String): String = engine?.diagnosticsJson(appJson) ?: "{}"

    suspend fun selfTestJson(): String = engine?.selfTestJson() ?: "[]"

    suspend fun runPhoneDiagnostics(
        role: com.duochat.app.diagnostics.PhoneRole,
        peer: String?,
        code: String?,
        progress: (com.duochat.app.diagnostics.Check) -> Unit,
    ): com.duochat.app.diagnostics.DiagnosticRun =
        com.duochat.app.diagnostics.PhoneDiagnostics.run(getApplication(), engine, role, peer, code, progress)

    suspend fun diagStatusJson(): String = checkNotNull(engine) { "Chat is not ready." }.diagStatusJson()

    suspend fun diagExport(about: String): String = checkNotNull(engine) { "Chat is not ready." }.diagExport(about)

    suspend fun diagClear() { checkNotNull(engine) { "Chat is not ready." }.diagClear() }

    suspend fun setDiagEnabled(on: Boolean) { checkNotNull(engine) { "Chat is not ready." }.setDiagEnabled(on) }

    fun setSecureScreen(on: Boolean) {
        viewModelScope.launch { engine?.setSecureScreen(on) }
    }

    fun setSyncMedia(on: Boolean) {
        viewModelScope.launch { engine?.setSyncMedia(on) }
    }

    suspend fun storageByChatJson(): String = engine?.storageByChatJson() ?: "[]"

    fun quickSendTimes(onResult: (List<Pair<String, Long>>) -> Unit) {
        viewModelScope.launch { onResult(engine?.quickSendTimes().orEmpty()) }
    }

    fun ownCard(): String = runCatching { engine?.ownCard() }.getOrNull().orEmpty()

    private fun <T> withEngine(onResult: (Result<T>) -> Unit, block: suspend (com.duochat.app.engine.ChatEngineApi) -> Result<T>) {
        val current = engine ?: run {
            onResult(Result.failure(IllegalStateException("Chat is not ready.")))
            return
        }
        viewModelScope.launch { onResult(runCatching { block(current).getOrThrow() }) }
    }

    private val _sharedDraft = MutableStateFlow<SharedDraft?>(null)
    internal val sharedDraft = _sharedDraft.asStateFlow()
    private val _sendingShare = MutableStateFlow(false)
    internal val sendingShare = _sendingShare.asStateFlow()

    internal val pendingDrafts = PendingDrafts()
    private val pendingShares = PendingShares<SharedDraft>()
    @Volatile private var shareGeneration = 0L

    internal fun receiveShare(intent: Intent) {
        val draft = SharedDraft.read(intent) ?: return
        if (!_sendingShare.value && _sharedDraft.value == null) {
            _sharedDraft.value = draft
        } else if (!pendingShares.offer(draft)) {
            android.widget.Toast.makeText(getApplication<Application>(), "Too many pending shares. Finish one and try again.", android.widget.Toast.LENGTH_LONG).show()
        }
    }

    private fun advanceShare() {
        _sharedDraft.value = pendingShares.next()
    }

    private val _notificationChat = MutableStateFlow<String?>(null)

    /** The chat of a tapped notification, waiting for the screen to open it. */
    internal val notificationChat = _notificationChat.asStateFlow()

    internal fun receiveNotification(intent: Intent) {
        if (EngineHost.switchingProfile || settings.value.network.transportMode == TransportMode.PRIVATE_NETWORK) return
        val uri = intent.data ?: return
        if (uri.scheme != "privcord" || uri.authority != "notification") return
        uri.lastPathSegment?.takeIf { it.startsWith("chat:") }?.let { _notificationChat.value = it.removePrefix("chat:") }
    }

    internal fun notificationChatOpened() {
        _notificationChat.value = null
    }

    internal fun dismissShare() {
        if (!_sendingShare.value) advanceShare()
    }

    internal fun sendShare(destination: String, onSent: () -> Unit) {
        val draft = _sharedDraft.value ?: return
        if (_sendingShare.value || locked.value || draft.destination?.let { it != destination } == true) return
        val current = engine ?: return
        val account = chat.value?.uid ?: return
        _sendingShare.value = true
        val generation = shareGeneration
        viewModelScope.launch {
            var remaining = draft.copy(error = null)
            val app = getApplication<Application>()
            fun checkSession() {
                check(shareGeneration == generation && !locked.value && engine === current && chat.value?.uid == account) { "Unlock PrivCord and try again." }
            }
            try {
                remaining.text?.let { text ->
                    checkSession()
                    current.send(destination, text, null).getOrThrow()
                    remaining = remaining.copy(text = null, destination = destination)
                    if (shareGeneration != generation) return@launch
                    _sharedDraft.value = remaining
                }
                while (remaining.files.isNotEmpty()) {
                    checkSession()
                    val uri = remaining.files.first()
                    val file = withContext(Dispatchers.IO) {
                        val authority = checkNotNull(uri.authority)
                        val provider = app.packageManager.resolveContentProvider(authority, 0)
                        check(provider?.packageName != app.packageName) { "PrivCord’s private files cannot be shared here." }
                        readPicked(app, uri)
                    }
                    val big = file.file
                    // A big file's copy in the cache (up to 2 GB) goes whatever happens, also when the app locked meanwhile.
                    try {
                        checkSession()
                        if (big != null) current.sendFileFrom(destination, file.name, file.mime, big, null).getOrThrow()
                        else current.sendFile(destination, file.name, file.mime, file.bytes, null).getOrThrow()
                    } finally {
                        big?.delete()
                    }
                    remaining = remaining.copy(files = remaining.files.drop(1), destination = destination)
                    if (shareGeneration != generation) return@launch
                    _sharedDraft.value = remaining
                }
                if (shareGeneration != generation) return@launch
                advanceShare()
                onSent()
            } catch (cancelled: kotlinx.coroutines.CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                if (shareGeneration == generation) _sharedDraft.value = remaining.copy(error = error.message ?: "Could not send the share.")
            } finally {
                if (shareGeneration == generation) _sendingShare.value = false
            }
        }
    }

    /**
     * Files picked in a chat, read and sent here so that turning the phone or going Back does not drop the rest.
     * [label] and [fraction] (-1 when unknown) show progress while it works; [error] is what to tell once it ended.
     */
    data class Attaching(val chatId: String, val label: String? = null, val fraction: Float = -1f, val error: String? = null, val retryCapture: File? = null, val retryReply: String? = null)

    private val _attaching = MutableStateFlow<Attaching?>(null)
    internal val attaching = _attaching.asStateFlow()
    @Volatile private var attachCancelled = false
    private var attachJob: Job? = null

    /** Sends the first five of [uris] to [chatId], one after the other; [onFirstSent] runs once the reply has gone. */
    internal fun sendPicked(chatId: String, uris: List<android.net.Uri>, replyToId: String?, onFirstSent: () -> Unit) {
        sendAttachments(chatId, uris, replyToId, onFirstSent)
    }

    internal fun sendCapturedPhoto(chatId: String, capture: File, replyToId: String?, onFirstSent: () -> Unit) {
        val app = getApplication<Application>()
        val uri = androidx.core.content.FileProvider.getUriForFile(app, "${app.packageName}.camera", capture)
        sendAttachments(chatId, listOf(uri), replyToId, onFirstSent, capture)
    }

    private fun sendAttachments(
        chatId: String,
        uris: List<android.net.Uri>,
        replyToId: String?,
        onFirstSent: () -> Unit,
        capture: File? = null,
    ) {
        val current = engine
        val account = chat.value?.uid
        val generation = shareGeneration
        val previous = attachJob
        attachJob = viewModelScope.launch {
            previous?.join()
            var allSent = false
            var sentCount = 0
            val batch = uris.take(5)
            attachCancelled = false
            fun sameSession() = shareGeneration == generation && current != null && account != null &&
                !locked.value && engine === current && chat.value?.uid == account
            fun failure(message: String): String = if (sentCount == 0) message
                else "$message Added $sentCount of ${batch.size} selected files. Re-select only the remaining files."
            try {
            val app = getApplication<Application>()
            var replyTo = replyToId
            for (uri in batch) {
                if (attachCancelled || !sameSession()) {
                    if (shareGeneration == generation) _attaching.value = Attaching(chatId, error = failure("Attachment sending stopped."))
                    return@launch
                }
                _attaching.value = Attaching(chatId, "Preparing the file…")
                val read = withContext(Dispatchers.IO) {
                    runCatching {
                        readPicked(app, uri, { done, total ->
                            val fraction = if (total > 0) (done.toFloat() / total).coerceIn(0f, 1f) else -1f
                            if (shareGeneration == generation) _attaching.value = Attaching(chatId, "Preparing the file…", fraction)
                        }, { attachCancelled || shareGeneration != generation })
                    }
                }
                if (attachCancelled || !sameSession()) {
                    read.getOrNull()?.file?.delete()
                    if (shareGeneration == generation) _attaching.value = Attaching(chatId, error = failure("Attachment sending stopped."))
                    return@launch
                }
                val file = read.getOrNull()
                if (file == null) {
                    com.duochat.app.engine.Diag.log("ui", "attach: could not read", read.exceptionOrNull()?.javaClass?.simpleName ?: "")
                    _attaching.value = Attaching(chatId, error = failure(read.exceptionOrNull()?.message ?: "Could not read that file."))
                    return@launch
                }
                val big = file.file
                val sent = try {
                    check(sameSession()) { "Unlock the original chat and try again." }
                    val targetEngine = checkNotNull(current)
                    if (big != null) {
                        // The engine now copies it into its own store (no cancelling that part): an indeterminate bar says it is working.
                        _attaching.value = Attaching(chatId, "Adding ${file.name} to the chat…")
                        targetEngine.sendFileFrom(chatId, file.name, file.mime, big, replyTo)
                    } else {
                        targetEngine.sendFile(chatId, file.name, file.mime, file.bytes, replyTo)
                    }
                } catch (cancelled: kotlinx.coroutines.CancellationException) {
                    throw cancelled
                } catch (error: Exception) {
                    Result.failure(error)
                } finally {
                    big?.delete()
                }
                if (shareGeneration != generation) return@launch
                if (sent.isFailure) {
                    _attaching.value = Attaching(chatId, error = failure(sent.exceptionOrNull()?.message ?: "Could not send that file."))
                    return@launch
                }
                sentCount++
                if (replyTo != null) { replyTo = null; onFirstSent() }
            }
            // Only the first five are taken at once: say so, instead of dropping the rest without a word.
            _attaching.value = if (uris.size > 5) Attaching(chatId, error = "Sent the first 5 of ${uris.size} files. Pick the rest again.") else null
            allSent = true
            } finally {
                // A photo taken from the attach menu lives in our cache only until it has been read. It exists nowhere else,
                // so when it could not be sent it is kept in the gallery first instead of being lost.
                val app = getApplication<Application>()
                val keep = !allSent && !attachCancelled && isActive && shareGeneration == generation
                var kept = false
                capture?.let { checkedCameraCapture(app.cacheDir, it) }?.let { file ->
                    if (keep && file.length() > 0) {
                        kept = runCatching { saveToDevice(app, file.name, "image/jpeg", file)?.isSuccess == true }.getOrDefault(false) || kept
                    }
                    if (allSent || attachCancelled || shareGeneration != generation || kept || file.length() == 0L) {
                        file.delete()
                    } else if (keep) {
                        val shown = _attaching.value
                        val note = "The photo could not be saved to your gallery. It is kept for retry in this chat."
                        _attaching.value = Attaching(chatId, error = shown?.error?.let { "$it $note" } ?: note, retryCapture = file, retryReply = replyToId)
                    }
                }
                if (kept) {
                    val shown = _attaching.value
                    val note = "The photo was saved to your gallery."
                    _attaching.value = Attaching(chatId, error = shown?.error?.let { "$it $note" } ?: note)
                }
            }
        }
    }

    internal fun cancelAttach() {
        attachCancelled = true
    }

    /** The screen has shown the error of [shown]. */
    internal fun attachErrorShown(shown: Attaching) {
        if (_attaching.value == shown) {
            // The retryable capture is discarded only when the person explicitly dismisses that photo.
            shown.retryCapture?.let { checkedCameraCapture(getApplication<Application>().cacheDir, it)?.delete() }
            _attaching.value = null
        }
    }

    internal fun retryCapturedPhoto(shown: Attaching) {
        if (_attaching.value != shown || locked.value) return
        val capture = shown.retryCapture ?: return
        val checked = checkedCameraCapture(getApplication<Application>().cacheDir, capture) ?: return
        if (!checked.isFile) {
            _attaching.value = Attaching(shown.chatId, error = "The saved photo is no longer available.")
            return
        }
        _attaching.value = null
        sendCapturedPhoto(shown.chatId, checked, shown.retryReply) {}
    }

    data class FriendAdd(val busy: Boolean = false, val uid: String? = null, val error: String? = null)
    private val _friendAdd = MutableStateFlow(FriendAdd())
    internal val friendAdd = _friendAdd.asStateFlow()
    private var friendAddGeneration = 0L

    fun addFriend(text: String) {
        if (_friendAdd.value.busy) return
        val generation = ++friendAddGeneration
        _friendAdd.value = FriendAdd(busy = true)
        withEngine<String>({ result ->
            _friendAdd.value = if (generation == friendAddGeneration) {
                result.fold(onSuccess = { FriendAdd(uid = it) }, onFailure = { FriendAdd(error = it.message ?: "Could not add that invite.") })
            } else FriendAdd()
        }) { it.addFriend(text) }
    }
    fun dismissFriendAdd() {
        friendAddGeneration++
        _friendAdd.value = FriendAdd(busy = _friendAdd.value.busy)
    }

    fun createInvite(onResult: (Result<com.duochat.app.data.ActiveInvite>) -> Unit) = withEngine(onResult) { it.createInvite() }

    fun acceptRequest(uid: String, onResult: (Result<String>) -> Unit) = withEngine(onResult) { it.acceptRequest(uid) }

    fun retryAnswer() {
        engine?.retryAnswer()
    }

    fun closeInvite() {
        engine?.closeInvite()
    }

    fun clearAnswer() {
        engine?.clearAnswer()
    }

    fun dismissRequest(uid: String) {
        engine?.dismissRequest(uid)
    }

    data class ChannelJoin(val busy: Boolean = false, val joined: String? = null, val error: String? = null)
    private val _channelJoin = MutableStateFlow(ChannelJoin())
    internal val channelJoin = _channelJoin.asStateFlow()
    private var channelJoinGeneration = 0L

    fun toggleSavedLocationArea(code: String) {
        val normalized = locationChannelName(code)?.removePrefix("area-") ?: return
        updateSettings {
            if (network.transportMode == TransportMode.PRIVATE_NETWORK) return@updateSettings this
            val saved = if (normalized in savedLocationAreas) savedLocationAreas - normalized
                else (listOf(normalized) + savedLocationAreas).take(MAX_SAVED_LOCATION_AREAS)
            copy(savedLocationAreas = saved)
        }
    }

    fun joinChannel(name: String) {
        if (_channelJoin.value.busy) return
        val generation = ++channelJoinGeneration
        _channelJoin.value = ChannelJoin(busy = true)
        withEngine<String>({ result ->
            _channelJoin.value = if (generation == channelJoinGeneration) {
                result.fold(onSuccess = { ChannelJoin(joined = it) }, onFailure = { ChannelJoin(error = it.message ?: "Could not join this channel.") })
            } else ChannelJoin()
        }) { it.joinChannel(name) }
    }

    fun dismissChannelJoin() {
        channelJoinGeneration++
        _channelJoin.value = ChannelJoin(busy = _channelJoin.value.busy)
    }

    fun channelJoinTimedOut() {
        if (_channelJoin.value.joined != null) _channelJoin.value = ChannelJoin(error = "Joined, but the channel has not appeared yet. Reopen Public channels to find it.")
    }

    fun leaveChannel(id: String, onResult: (Result<Unit>) -> Unit) = withEngine(onResult) { it.leaveChannel(id) }

    fun muteSender(uid: String) {
        engine?.muteSender(uid)
    }

    fun markChecked(uid: String) {
        viewModelScope.launch { engine?.markChecked(uid) }
    }

    fun renameFriend(uid: String, name: String, onResult: (Result<Unit>) -> Unit) = withEngine(onResult) { it.renameFriend(uid, name) }

    fun removeFriend(uid: String, onResult: (Result<Unit>) -> Unit) = withEngine(onResult) { it.removeFriend(uid) }
    fun requestChat(uid: String, onResult: (Result<Unit>) -> Unit = {}) = withEngine(onResult) { it.requestChat(uid) }
    fun repairFriend(uid: String, onResult: (Result<Unit>) -> Unit) = withEngine(onResult) { it.repairFriend(uid) }

    fun removeBlocker(uid: String): String? = engine?.removeBlocker(uid)

    /**
     * A group being created and the one just made, kept here rather than on the screen: turning the phone rebuilds the
     * screen, which would enable Create again (a second group) and send the jump to the new chat to the old screen.
     */
    private val _creatingGroup = MutableStateFlow(false)
    internal val creatingGroup = _creatingGroup.asStateFlow()
    private val _createdGroup = MutableStateFlow<String?>(null)
    internal val createdGroup = _createdGroup.asStateFlow()
    fun createdGroupShown() { _createdGroup.value = null }

    fun createGroup(name: String, memberUids: List<String>, onResult: (Result<String>) -> Unit) {
        if (_creatingGroup.value) return
        _creatingGroup.value = true
        withEngine<String>({ result ->
            _creatingGroup.value = false
            result.onSuccess { _createdGroup.value = it }
            onResult(result)
        }) { it.createGroup(name, memberUids) }
    }

    fun recreateLegacyGroup(oldId: String, onResult: (Result<String>) -> Unit) =
        withEngine(onResult) { it.recreateLegacyGroup(oldId) }

    fun dismissLegacyGroup(oldId: String) = withEngine({}) { it.dismissLegacyGroup(oldId) }

    fun addToGroup(groupId: String, uids: List<String>, onResult: (Result<Unit>) -> Unit) =
        withEngine(onResult) { it.addToGroup(groupId, uids) }

    fun removeFromGroup(groupId: String, uid: String, onResult: (Result<Unit>) -> Unit) =
        withEngine(onResult) { it.removeFromGroup(groupId, uid) }

    fun leaveGroup(groupId: String, onResult: (Result<Unit>) -> Unit) = withEngine(onResult) { it.leaveGroup(groupId) }

    fun renameGroup(groupId: String, name: String, onResult: (Result<Unit>) -> Unit) =
        withEngine(onResult) { it.renameGroup(groupId, name) }

    fun send(conversationId: String, text: String, replyToId: String?, onResult: (Result<Unit>) -> Unit) =
        withEngine(onResult) { it.send(conversationId, text, replyToId) }

    fun scheduleMessage(conversationId: String, text: String, at: Long, onResult: (Result<Unit>) -> Unit) =
        withEngine(onResult) { it.scheduleMessage(conversationId, text, at) }

    fun cancelScheduled(id: String, onResult: (Result<Unit>) -> Unit) =
        withEngine(onResult) { it.cancelScheduled(id) }

    fun sendFile(conversationId: String, name: String, mime: String, bytes: ByteArray, replyToId: String?, onResult: (Result<Unit>) -> Unit) =
        withEngine(onResult) { it.sendFile(conversationId, name, mime, bytes, replyToId) }

    /** A file read from [file] (a copy made in the cache folder), which is removed once it has been handed to the engine. */
    fun sendBigFile(conversationId: String, name: String, mime: String, file: java.io.File, replyToId: String?, onResult: (Result<Unit>) -> Unit) =
        withEngine<Unit>({ r -> file.delete(); onResult(r) }) { it.sendFileFrom(conversationId, name, mime, file, replyToId) }

    suspend fun saveFile(messageId: String, dest: java.io.File) = engine?.saveFileTo(messageId, dest)

    suspend fun getFile(messageId: String) = engine?.getFile(messageId)

    fun retry(messageId: String) {
        viewModelScope.launch { engine?.retry(messageId) }
    }

    fun clearNotice() {
        engine?.clearNotice()
    }

    fun deleteMessage(messageId: String, everyone: Boolean) {
        viewModelScope.launch { engine?.deleteMessage(messageId, everyone) }
    }

    fun loadEarlier(conversationId: String) {
        viewModelScope.launch { engine?.loadEarlier(conversationId) }
    }

    fun react(messageId: String, emoji: String) {
        viewModelScope.launch { engine?.react(messageId, emoji) }
    }

    fun search(query: String): List<SearchHit> = engine?.search(query).orEmpty()

    fun exportBackup(passphrase: String, onResult: (Result<String>) -> Unit) {
        viewModelScope.launch { onResult(engine?.exportBackup(passphrase) ?: Result.failure(IllegalStateException("Not ready yet."))) }
    }

    fun importBackup(text: String, passphrase: String, onResult: (Result<String>) -> Unit) {
        viewModelScope.launch { onResult(engine?.importBackup(text, passphrase) ?: Result.failure(IllegalStateException("Not ready yet."))) }
    }

    fun clearChat(conversationId: String) {
        viewModelScope.launch { engine?.clearChat(conversationId) }
    }

    /** Settings > Your data: clears every chat's messages and keeps the identity, friends and groups. */
    fun clearLocalData(onResult: (Result<Unit>) -> Unit) = withEngine(onResult) { it.clearAllMessages() }

    /** Looks for a friend over Bluetooth. Fails with a readable message instead of prompting. */
    fun connectBluetooth(uid: String, onResult: (Result<Unit>) -> Unit) =
        withEngine(onResult) { it.connectBluetooth(uid, manual = true) }

    /** Call after the user answered the Bluetooth permission prompt. */
    fun refreshBluetooth() {
        engine?.refreshBluetooth()
    }

    fun cancelManual() {
        engine?.cancelManual()
    }

    fun confirmManual() {
        engine?.confirmManual()
    }

    fun createManualOffer(onResult: (Result<String>) -> Unit) = withEngine(onResult) { Result.success(it.createManualOffer()) }

    fun applyManualAnswer(code: String, onResult: (Result<Unit>) -> Unit) =
        withEngine(onResult) { Result.success(it.applyManualAnswer(code)) }

    fun acceptManualOffer(code: String, onResult: (Result<String>) -> Unit) =
        withEngine(onResult) { Result.success(it.acceptManualOffer(code)) }

    /**
     * App-wide emergency kill switch ("NUKE DUOCHAT"). Erases all local PrivCord
     * data, then restarts with a brand-new identity. The honest report is
     * exposed through [killSwitchReport] until acknowledged.
     */
    fun runNuke() {
        if (EngineHost.switchingProfile) return
        val application = getApplication<Application>()
        viewModelScope.launch {
            shareGeneration++
            dismissChannelJoin()
            dismissFriendAdd()
            attachCancelled = true
            attachJob?.cancel()
            attachJob = null
            _attaching.value = null
            pendingDrafts.clear()
            pendingShares.clear()
            _sharedDraft.value = null
            _sendingShare.value = false
            updateSettings { copy(keepRunning = false, periodicDelivery = false, pushDelivery = false, pushEndpoint = "", pushSecret = "") }
            BackgroundCheck.cancel(application)
            // Message previews in the notification shade and the weekly backups (folder grant and passphrase) would
            // otherwise outlive the erase.
            runCatching { androidx.core.app.NotificationManagerCompat.from(application).cancelAll() }
            runCatching { com.duochat.app.data.AutoBackup.disable(application, wipe = true) }
            // The Rust build keeps its data in the engine's own database and Keystore slot: erase those first.
            val engineWipe = runCatching { engine?.clearLocalData() }
            // Stop the process-owned jobs and wait for the native database to close before deleting its files.
            stopEngine()
            EngineHost.awaitStopped()
            try {
                val report = killSwitchExecutor.execute(
                    scope = com.duochat.app.security.KillSwitchScope.APPLICATION,
                    mode = com.duochat.app.security.KillSwitchMode.LOCAL_ONLY,
                    hooks = com.duochat.app.security.AppWideHooks(
                        context = application,
                        conversationId = AppConfig.conversationId,
                        databaseProvider = { database },
                        identityManager = identityManager,
                        uid = LOCAL_ID,
                    ),
                )
                // A failed engine wipe must not read as "complete": keep the report partial.
                engineWipe.exceptionOrNull()?.let {
                    report.steps.add(
                        com.duochat.app.security.KillSwitchStepResult(
                            "engine.wipe",
                            com.duochat.app.security.StepStatus.FAILED,
                            it.message,
                        ),
                    )
                }
                _killSwitchReport.value = report
            } finally {
                // The settings file is cleared by the kill switch; drop the copy this process still holds too.
                runCatching { settingsRepository.reset() }
                // Regardless of partial failures, restart so the app lands on a
                // fresh identity (erased crypto state is reported as failed if not).
                startEngine()
            }
        }
    }

    /** Removes the completed kill-switch report after the user reads it. */
    fun acknowledgeKillSwitch() {
        killSwitchExecutor.clearReportFile()
        _killSwitchReport.value = null
    }

}
