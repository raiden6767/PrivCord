package com.duochat.app

import android.Manifest
import android.bluetooth.BluetoothAdapter
import android.content.Intent
import android.widget.Toast
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.widthIn
import androidx.compose.ui.Alignment
import androidx.compose.ui.unit.dp
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import com.duochat.app.ble.AndroidBleEnvironment
import com.duochat.app.ble.BleAvailability
import com.duochat.app.ble.BlePermissions
import com.duochat.app.data.EnginePhase
import com.duochat.app.data.TransportMode
import com.duochat.app.data.allowsMatrixConnection
import com.duochat.app.ui.AddFriendScreen
import com.duochat.app.ui.AppViewModel
import com.duochat.app.ui.ChatScreen
import com.duochat.app.ui.LocalSaveFile
import com.duochat.app.ui.DuoChatTheme
import com.duochat.app.ui.FatalScreen
import com.duochat.app.ui.FriendDetailsDialog
import com.duochat.app.ui.GroupDetailsScreen
import com.duochat.app.ui.HomeScreen
import com.duochat.app.ui.LoadingScreen
import com.duochat.app.ui.routeDepth
import com.duochat.app.ui.screenTransition
import com.duochat.app.ui.ManualConnectDialog
import com.duochat.app.ui.NewGroupScreen
import com.duochat.app.ui.NukeDialog
import com.duochat.app.ui.OnboardingScreen
import com.duochat.app.ui.SettingsDialog
import com.duochat.app.ui.ShareToChatDialog

class MainActivity : FragmentActivity() {
    private val chatModel by lazy { ViewModelProvider(this)[AppViewModel::class.java] }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (savedInstanceState == null) {
            chatModel.receiveShare(intent)
            if ((intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0) chatModel.receiveNotification(intent)
        } else if (!savedInstanceState.getBoolean(SHARE_CONSUMED, true) && chatModel.sharedDraft.value == null) {
            // The process was ended while the share dialog was open: the new ViewModel has no draft, so read it again.
            chatModel.receiveShare(intent)
        }
        setContent {
            val viewModel = chatModel
            val settings by viewModel.settings.collectAsStateWithLifecycle()
            DuoChatTheme(settings) {
                Surface(modifier = Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
                    RootScreen(viewModel)
                }
            }
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        // A share that was dismissed or sent (or partly sent, so nothing goes twice) is not offered again on restore.
        val draft = chatModel.sharedDraft.value
        outState.putBoolean(SHARE_CONSUMED, draft == null || draft.destination != null)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        chatModel.receiveShare(intent)
        chatModel.receiveNotification(intent)
    }

    // On screen or not is one of the inputs of the shared background policy (how hard Bluetooth scans, for one).
    override fun onStart() {
        super.onStart()
        chatModel.onScreenStarted()
    }

    override fun onStop() {
        chatModel.onScreenStopped()
        super.onStop()
    }
}

// Where the user is, as plain text so it survives process death and rotation:
// "home", "add", "newgroup", "chat:<id>" (friend or group chat), "group:<groupId>" (details).
private const val HOME = "home"
private const val BITCHAT = "bitchat"
private const val SHARE_CONSUMED = "share_consumed"

@Composable
private fun RootScreen(viewModel: AppViewModel) {
    val chat by viewModel.chat.collectAsStateWithLifecycle()
    val settings by viewModel.settings.collectAsStateWithLifecycle()
    val killSwitchReport by viewModel.killSwitchReport.collectAsStateWithLifecycle()
    val locked by viewModel.locked.collectAsStateWithLifecycle()
    val sharedDraft by viewModel.sharedDraft.collectAsStateWithLifecycle()
    val sendingShare by viewModel.sendingShare.collectAsStateWithLifecycle()
    val attaching by viewModel.attaching.collectAsStateWithLifecycle()
    val context = LocalContext.current

    var route by rememberSaveable { mutableStateOf(HOME) }
    val friendAdd by viewModel.friendAdd.collectAsStateWithLifecycle()
    LaunchedEffect(route) { if (route != "add") viewModel.dismissFriendAdd() }
    var bitChatPeer by rememberSaveable { mutableStateOf<String?>(null) }
    val creatingGroup by viewModel.creatingGroup.collectAsStateWithLifecycle()
    val createdGroup by viewModel.createdGroup.collectAsStateWithLifecycle()
    // A group made while the phone turned: its own screen's callback went to the old screen, so open the chat from here.
    LaunchedEffect(createdGroup) {
        createdGroup?.let { route = "chat:$it" }
        if (createdGroup != null) viewModel.createdGroupShown()
    }
    var settingsOpen by rememberSaveable { mutableStateOf(false) }
    var privateNetworksOpen by rememberSaveable { mutableStateOf(false) }
    var manualOpen by rememberSaveable { mutableStateOf(false) }
    var nukeOpen by rememberSaveable { mutableStateOf(false) }
    var panic by remember { mutableStateOf(false) }
    var channelsOpen by rememberSaveable { mutableStateOf(false) }
    val channelJoin by viewModel.channelJoin.collectAsStateWithLifecycle()
    val joinedChannel = channelJoin.joined
    val joinedChannelReady = joinedChannel != null && chat?.channels?.any { it.id == joinedChannel } == true
    LaunchedEffect(channelsOpen, joinedChannel, joinedChannelReady, locked) {
        if (!locked && channelsOpen && joinedChannel != null) {
            if (joinedChannelReady) {
                channelsOpen = false
                viewModel.dismissChannelJoin()
                route = "chat:$joinedChannel"
            } else {
                kotlinx.coroutines.delay(10_000)
                viewModel.channelJoinTimedOut()
            }
        }
    }
    val canOpenBitChat = {
        val current = viewModel.settings.value
        route == BITCHAT && !viewModel.locked.value && !nukeOpen && current.bitChatEnabled &&
            current.network.allowsPublicBitChat
    }
    val showSavedBitChat = settings.bitChatEnabled && !locked && !nukeOpen && settings.network.allowsPublicBitChat
    val bitChatPeerRevision by com.duochat.app.rustcore.BitChatSavedPeers.revision.collectAsStateWithLifecycle()
    val savedBitChatPeers by androidx.compose.runtime.produceState(emptyMap<String, String>(), bitChatPeerRevision, showSavedBitChat) {
        value = if (showSavedBitChat) kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
            com.duochat.app.rustcore.BitChatSavedPeers(context.applicationContext).load()
        } else emptyMap()
    }
    val bitChatRestriction = when {
        !settings.network.bluetooth -> "Turn on Bluetooth in PrivCord’s connection settings."
        settings.network.torMode -> "Nearby BitChat is unavailable while Tor mode is on."
        !settings.network.transportMode.allowsPassiveBluetooth -> "This connection mode disables Nearby BitChat."
        else -> null
    }
    LaunchedEffect(locked, nukeOpen, settings.bitChatEnabled) {
        if ((locked || nukeOpen || !settings.bitChatEnabled) && route == BITCHAT) route = HOME
    }
    var friendDialog by rememberSaveable { mutableStateOf<String?>(null) }

    val lifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_RESUME -> { viewModel.onEntered(); viewModel.setVisible(!viewModel.locked.value) }
                Lifecycle.Event.ON_PAUSE -> { viewModel.setVisible(false); viewModel.onLeft() }
                else -> Unit
            }
            com.duochat.app.engine.Diag.log("app", "screen lifecycle", event.name.removePrefix("ON_").lowercase())
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(locked, lifecycleOwner) {
        viewModel.setVisible(!locked && lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED))
    }

    // Where the person is, for the diagnostic log (which chat is never named, only that one is open).
    LaunchedEffect(route) { com.duochat.app.engine.Diag.log("nav", "screen", route.substringBefore(':')) }
    LaunchedEffect(settingsOpen) { com.duochat.app.engine.Diag.log("nav", "settings", if (settingsOpen) "opened" else "closed") }
    LaunchedEffect(manualOpen) { com.duochat.app.engine.Diag.log("nav", "connect-with-a-code dialog", if (manualOpen) "opened" else "closed") }
    LaunchedEffect(channelsOpen) { com.duochat.app.engine.Diag.log("nav", "channels dialog", if (channelsOpen) "opened" else "closed") }
    LaunchedEffect(friendDialog != null) { com.duochat.app.engine.Diag.log("nav", "friend details dialog", if (friendDialog != null) "opened" else "closed") }
    LaunchedEffect(nukeOpen) { com.duochat.app.engine.Diag.log("nav", "erase-everything dialog", if (nukeOpen) "opened" else "closed") }

    val notificationPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        com.duochat.app.engine.Diag.log("perm", "notification permission", "granted=$granted")
        if (granted) viewModel.updateSettings { copy(notificationsEnabled = true) }
    }
    val requestNotifications = {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        } else {
            viewModel.updateSettings { copy(notificationsEnabled = true) }
        }
    }

    var pendingBluetoothChat by rememberSaveable { mutableStateOf<String?>(null) }
    fun bluetoothNotice(message: String) = Toast.makeText(context, message, Toast.LENGTH_LONG).show()
    fun connectBluetooth(uid: String) {
        if (route != "chat:$uid" || viewModel.locked.value) return
        viewModel.connectBluetooth(uid) { result ->
            result.exceptionOrNull()?.message?.let { bluetoothNotice(it) }
                ?: bluetoothNotice("Looking nearby. Ask your friend to open this chat and tap Connect via Bluetooth.")
        }
    }
    val enableBluetooth = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) {
        val uid = pendingBluetoothChat
        pendingBluetoothChat = null
        viewModel.refreshBluetooth()
        if (uid != null && route == "chat:$uid" && !viewModel.locked.value) {
            if (it.resultCode == android.app.Activity.RESULT_OK) connectBluetooth(uid)
            else bluetoothNotice("Turn on Bluetooth to connect nearby.")
        }
    }
    fun continueBluetooth(uid: String) {
        pendingBluetoothChat = null
        if (route != "chat:$uid" || viewModel.locked.value) return
        when (AndroidBleEnvironment(context).availability()) {
            BleAvailability.READY -> connectBluetooth(uid)
            BleAvailability.ADAPTER_OFF -> {
                pendingBluetoothChat = uid
                try {
                    enableBluetooth.launch(Intent(BluetoothAdapter.ACTION_REQUEST_ENABLE))
                } catch (_: android.content.ActivityNotFoundException) {
                    pendingBluetoothChat = null
                    bluetoothNotice("Turn on Bluetooth in Quick Settings, then try again.")
                }
            }
            BleAvailability.UNSUPPORTED -> bluetoothNotice("This phone does not support Bluetooth LE.")
            BleAvailability.NEEDS_PERMISSION -> {
                val permission = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) "Nearby devices" else "Location"
                bluetoothNotice("Allow $permission for PrivCord in Android Settings to connect.")
            }
        }
    }
    val bluetoothPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
        viewModel.refreshBluetooth()
        pendingBluetoothChat?.let(::continueBluetooth)
    }

    val state = chat
    // Screen privacy: hide this app from screenshots and the app switcher while the shared preference is on.
    val secureScreen = state?.prefs?.secureScreen == true
    LaunchedEffect(secureScreen) {
        (context as? android.app.Activity)?.window?.let {
            if (secureScreen) it.addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE) else it.clearFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE)
        }
    }
    // "What's new", once after an update (the engine words it; the last version seen is kept on this phone).
    val newVersion = settings.lastSeenVersion != AppConfig.APP_VERSION
    val whatsNew by androidx.compose.runtime.produceState<com.duochat.app.data.WhatsNew?>(null, newVersion, state?.phase) {
        value = if (newVersion && state?.phase == EnginePhase.READY) {
            com.duochat.app.data.parseWhatsNew(viewModel.insight("whats_new", com.duochat.app.data.jsonString(AppConfig.APP_VERSION)))
        } else null
    }
    // A newer build, looked for when the app starts and again each time it comes back to the front (the process often stays
    // alive in the background, so "opening" the app is only a resume), at most every six hours. Never while Hide my IP or Tor
    // is on; "Later" snoozes it for 3 days.
    var update by androidx.compose.runtime.remember { androidx.compose.runtime.mutableStateOf<com.duochat.app.data.UpdateInfo?>(null) }
    val updatesAllowed = com.duochat.app.data.AppUpdate.mayCheck(settings.network)
    val resumes = com.duochat.app.UpdateSignal.resumes.value
    LaunchedEffect(settings.updateChecks, updatesAllowed, resumes) {
        val now = System.currentTimeMillis()
        if (update == null && settings.updateChecks && updatesAllowed &&
            com.duochat.app.data.AppUpdate.dueForCheck(com.duochat.app.UpdateSignal.lastCheck(context), now)
        ) {
            // Only a finished look counts: a failed one (no network yet) or one cut short is tried again at the next resume.
            com.duochat.app.AppUpdater.latest(context).onSuccess {
                com.duochat.app.UpdateSignal.recordCheck(context, now)
                // "Later" puts off the build that was shown, not every build after it: a newer one is offered at once.
                if (it != null && com.duochat.app.data.AppUpdate.shouldOffer(it, settings.updateSnoozedUntil, settings.updateSnoozedFor, now)) update = it
            }
        }
    }
    update?.takeIf { updatesAllowed }?.let { info ->
        com.duochat.app.ui.UpdateDialog(info) {
            update = null
            viewModel.updateSettings {
                copy(updateSnoozedUntil = System.currentTimeMillis() + 3 * 24 * 60 * 60 * 1000L, updateSnoozedFor = info.versionCode)
            }
        }
    }
    // Tell the engine which conversation is on screen (it marks messages read and stays quiet about them).
    val openChatId = route.takeIf { it.startsWith("chat:") }?.removePrefix("chat:")
    LaunchedEffect(openChatId, state?.phase) { if (state?.phase == EnginePhase.READY) viewModel.setOpenChat(openChatId) }

    // Ask for notification permission once the first friend exists (never before there is anything to be told about).
    val hasFriends = state?.contacts?.isNotEmpty() == true
    LaunchedEffect(hasFriends) {
        if (hasFriends && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    // Somebody typed our six words and answered: we confirm who it is before adding them.
    // Nothing from the chats (names, safety numbers) and no action is reachable over the app lock.
    if (!locked) state?.requests?.firstOrNull()?.let { request ->
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { viewModel.dismissRequest(request.uid) },
            title = { androidx.compose.material3.Text(if (request.inGroup) "${request.name} asked to chat" else "${request.name} used your invite") },
            text = {
                androidx.compose.material3.Text(
                    (if (request.inGroup) "You know ${request.name} from a group. Accepting makes you friends, so you can message each other directly. " else "") +
                        "Only add them if you expected this. To be sure it is really them, read these numbers to ${request.name} on a call or in person; they should see the same ones.\n\n${request.safetyNumber}",
                )
            },
            confirmButton = {
                androidx.compose.material3.TextButton(onClick = { viewModel.acceptRequest(request.uid) { r -> r.onSuccess { route = "chat:$it" } } }) {
                    androidx.compose.material3.Text("Add ${request.name}")
                }
            },
            dismissButton = {
                androidx.compose.material3.TextButton(onClick = { viewModel.dismissRequest(request.uid) }) { androidx.compose.material3.Text("Not them") }
            },
        )
    }

    // Which screen is showing: the phase screens first, then the chat routes. Changing it animates (see Motion.kt).
    // The opening animation (LoadingScreen) always gets a moment to play, even when the engine is ready at once.
    var opened by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        if (!opened) {
            androidx.compose.runtime.withFrameNanos { }
            if (android.animation.ValueAnimator.areAnimatorsEnabled()) kotlinx.coroutines.delay(2150)
            opened = true
        }
    }
    val screen = when {
        !opened -> "loading"
        locked -> "lock"
        state == null || state.phase == EnginePhase.STOPPED || state.phase == EnginePhase.STARTING -> "loading"
        state.phase == EnginePhase.NEEDS_IDENTITY -> "setup"
        state.phase == EnginePhase.ERROR -> "error"
        else -> route
    }
    val ready = routeDepth(screen) >= 0
    // A tapped notification opens its chat once the app is ready and unlocked (and the chat still exists).
    val notificationChat by viewModel.notificationChat.collectAsStateWithLifecycle()
    LaunchedEffect(notificationChat, ready && !locked) {
        val id = notificationChat ?: return@LaunchedEffect
        val now = state
        if (!ready || locked || now == null) return@LaunchedEffect
        if (exists(now, "chat:$id")) {
            settingsOpen = false
            route = "chat:$id"
        }
        viewModel.notificationChatOpened()
    }
    if (ready && state != null) {
        if (!locked) sharedDraft?.let { draft ->
            ShareToChatDialog(draft, state, sendingShare, viewModel::dismissShare) { destination ->
                viewModel.sendShare(destination) {
                    settingsOpen = false
                    route = "chat:$destination"
                }
            }
        }

        // A chat or group that no longer exists sends the user home instead of showing an empty screen.
        if (!exists(state, route)) route = HOME
        // One back handler for the whole app: group details go back to their chat, everything else home.
        BackHandler(enabled = route != HOME) {
            route = if (route.startsWith("group:")) "chat:" + route.removePrefix("group:") else HOME
        }
    }
    val back = { route = HOME }

    val chatNetwork = rememberSaveable { mutableStateOf(com.duochat.app.ui.ChatNetwork.PRIVCORD) }
    val chatList: @Composable () -> Unit = {
        if (state != null && !locked) {
            HomeScreen(
                draftTool = viewModel::chatTool,
                selectedId = openChatId,
                state = state,
                onOpenChat = { route = "chat:${it.id}" },
                pinned = state.prefs.pins,
                archived = state.prefs.archived,
                onTogglePin = viewModel::togglePin,
                onMuteUntil = viewModel::setMuteUntil,
                onMarkRead = viewModel::markChatRead,
                onSetArchived = { id, archived ->
                    viewModel.setArchived(id, archived) { result ->
                        result.onFailure { android.widget.Toast.makeText(context, it.message ?: "Could not update archive.", android.widget.Toast.LENGTH_SHORT).show() }
                    }
                },
                onClearChat = viewModel::clearChat,
                silentChats = state.prefs.silentChats,
                onAddFriend = { route = "add" },
                onNewGroup = { route = "newgroup" },
                onChannels = { channelsOpen = true },
                onNearbyBitChat = { bitChatPeer = null; route = BITCHAT },
                bitChatPeers = if (showSavedBitChat) savedBitChatPeers else emptyMap(),
                bitChatRestriction = bitChatRestriction,
                matrixAllowed = settings.matrixEnabled && route == HOME && !settingsOpen && !privateNetworksOpen &&
                    !nukeOpen && settings.network.allowsMatrixConnection(),
                enabledNetworks = buildList {
                    add(com.duochat.app.ui.ChatNetwork.PRIVCORD)
                    if (settings.bitChatEnabled) add(com.duochat.app.ui.ChatNetwork.BITCHAT)
                    if (settings.matrixEnabled) add(com.duochat.app.ui.ChatNetwork.MATRIX)
                },
                networkState = chatNetwork,
                onOpenBitChatPeer = { bitChatPeer = it; route = BITCHAT },
                onOpenSettings = { settingsOpen = true },
                onClearNotice = viewModel::clearNotice,
                onSearch = viewModel::search,
                onPanic = if (settings.panicWipe) ({ panic = true; nukeOpen = true }) else null,
                onOpenConversation = { route = "chat:$it" },
                onRecreateGroup = { old -> viewModel.recreateLegacyGroup(old) { r -> r.onSuccess { route = "chat:$it" } } },
                onDismissOldGroup = viewModel::dismissLegacyGroup,
                whatsNew = whatsNew,
                onDismissWhatsNew = { viewModel.updateSettings { copy(lastSeenVersion = AppConfig.APP_VERSION) } },
            )
        }
    }
    val viewport = androidx.compose.ui.platform.LocalConfiguration.current
    val split = viewport.screenWidthDp >= 840 && viewport.fontScale <= 1.4f
    val chatPositions = androidx.compose.runtime.saveable.rememberSaveableStateHolder()
    androidx.compose.animation.AnimatedContent(
        targetState = screen,
        transitionSpec = { screenTransition() },
        contentKey = { it },
        label = "screen",
        modifier = Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background),
    ) { shown ->
        // A tablet or desktop-sized window: the screens keep a phone-sized column in the middle, because a line of
        // text 1,000 dp wide is hard to read and chat bubbles end up a screen apart. Phones are narrower than this.
        androidx.compose.foundation.layout.Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
        androidx.compose.foundation.layout.Box(Modifier.widthIn(max = if (split && shown.startsWith("chat:")) 1160.dp else 720.dp).fillMaxHeight()) {
        when {
        shown == "lock" -> com.duochat.app.ui.LockScreen(onUnlocked = viewModel::unlock)

        shown == "loading" -> LoadingScreen("Opening your encrypted local data…")

        shown == "setup" -> OnboardingScreen(
            onCreate = viewModel::createIdentity,
            state = state,
            onJoinDevice = viewModel::joinDeviceLink,
            onStartScanOffer = viewModel::startScanLinkOffer,
            onSubmitLinkCode = viewModel::submitLinkCode,
            onCancelDeviceLink = viewModel::cancelDeviceLink,
            onDeviceLinked = viewModel::onDeviceLinked,
            onPrivateNetworks = { privateNetworksOpen = true },
        )

        shown == "error" -> FatalScreen(
            message = state?.error ?: "The chat engine could not start.",
            onRetry = viewModel::startEngine,
            onPrivateNetworks = { privateNetworksOpen = true },
        )

        // A screen on its way out can outlive its data (a chat removed, the engine restarting): draw nothing for it.
        state == null || !exists(state, shown) -> androidx.compose.foundation.layout.Box(Modifier.fillMaxSize())

        else -> {
            val openChatId = shown.takeIf { it.startsWith("chat:") }?.removePrefix("chat:")
            when {
                shown == BITCHAT -> com.duochat.app.ui.BitChatScreen(
                    allowed = canOpenBitChat,
                    displayName = settings.displayName,
                    initialPeer = bitChatPeer,
                    restriction = bitChatRestriction,
                    onOpenSettings = {
                        route = HOME
                        settingsOpen = true
                    },
                    onBack = back,
                )

                shown == "add" -> {
                    AddFriendScreen(
                        state = state,
                        ownCard = viewModel::ownCard,
                        addState = friendAdd,
                        onAdd = viewModel::addFriend,
                        onDismissAdd = viewModel::dismissFriendAdd,
                        onCreateInvite = viewModel::createInvite,
                        onCloseInvite = viewModel::closeInvite,
                        onRetryAnswer = viewModel::retryAnswer,
                        onClearAnswer = viewModel::clearAnswer,
                        onChecked = viewModel::markChecked,
                        onBack = back,
                        onOpenChat = { route = "chat:$it" },
                    )
                }

                shown == "newgroup" -> {
                    NewGroupScreen(
                        state = state,
                        onCreate = viewModel::createGroup,
                        onBack = back,
                        onCreated = { route = "chat:$it" },
                        creating = creatingGroup,
                    )
                }

                shown.startsWith("group:") -> {
                    val id = shown.removePrefix("group:")
                    GroupDetailsScreen(
                        state = state,
                        groupId = id,
                        onBack = { route = "chat:$id" },
                        onAddMembers = { uids, done -> viewModel.addToGroup(id, uids, done) },
                        onRemove = { uid, done -> viewModel.removeFromGroup(id, uid, done) },
                        onRename = { name, done -> viewModel.renameGroup(id, name, done) },
                        onLeave = { done -> viewModel.leaveGroup(id, done) },
                        onVerify = { friendDialog = it },
                        onMessage = { route = "chat:$it" },
                        onRequestChat = { viewModel.requestChat(it) },
                        onLeft = { route = "chat:$id" },
                    )
                }

                openChatId != null -> {
                    val isGroup = state.groups.any { it.groupId == openChatId }
                    androidx.compose.runtime.CompositionLocalProvider(
                        LocalSaveFile provides { id: String, dest: java.io.File -> viewModel.saveFile(id, dest) },
                    ) {
                        androidx.compose.foundation.layout.Row(Modifier.fillMaxSize()) {
                            if (split) {
                                androidx.compose.foundation.layout.Box(Modifier.widthIn(min = 320.dp, max = 320.dp).fillMaxHeight()) {
                                    chatList()
                                }
                                androidx.compose.material3.VerticalDivider()
                            }
                            chatPositions.SaveableStateProvider(openChatId) {
                                ChatScreen(
                                    state = state,
                                    conversationId = openChatId,
                                    chatTool = viewModel::chatTool,
                                    queueChatTool = viewModel::queueChatTool,
                                    pendingDrafts = viewModel.pendingDrafts,
                                    muteUntil = state.prefs.muteUntil[openChatId] ?: 0L,
                                    silent = openChatId in state.prefs.silentChats,
                                    onSetSilent = { on -> viewModel.setSilent(openChatId, on) },
                                    loadReceipts = viewModel::messageReceiptsJson,
                                    archived = openChatId in state.prefs.archived,
                                    onBack = back,
                                    onSend = { text, replyToId, done -> viewModel.send(openChatId, text, replyToId, done) },
                                    onSchedule = { text, at, done -> viewModel.scheduleMessage(openChatId, text, at, done) },
                                    onCancelScheduled = viewModel::cancelScheduled,
                                    onSendFile = { name, mime, bytes, replyToId, done -> viewModel.sendFile(openChatId, name, mime, bytes, replyToId, done) },
                                    onSendBigFile = { name, mime, file, replyToId, done -> viewModel.sendBigFile(openChatId, name, mime, file, replyToId, done) },
                                    loadFile = { id -> viewModel.getFile(id) },
                                    onRetry = viewModel::retry,
                                    onClearNotice = viewModel::clearNotice,
                                    onOpenDetails = { if (isGroup) route = "group:$openChatId" else friendDialog = openChatId },
                                    onVerify = { friendDialog = openChatId },
                                    onMuteUntil = { until -> viewModel.setMuteUntil(openChatId, until) },
                                    onSetArchived = { a ->
                                        viewModel.setArchived(openChatId, a) { result ->
                                            result.onSuccess { if (a && route == "chat:$openChatId") route = HOME }
                                                .onFailure { android.widget.Toast.makeText(context, it.message ?: "Could not change archive status.", android.widget.Toast.LENGTH_SHORT).show() }
                                        }
                                    },
                                    quickTimes = viewModel::quickSendTimes,
                                    onClearChat = { viewModel.clearChat(openChatId) },
                                    onLeaveChannel = {
                                        viewModel.leaveChannel(openChatId) { result ->
                                            result.onSuccess { if (route == "chat:$openChatId") route = HOME }
                                                .onFailure { android.widget.Toast.makeText(context, it.message ?: "Could not leave this channel.", android.widget.Toast.LENGTH_SHORT).show() }
                                        }
                                    },
                                    onMuteSender = viewModel::muteSender,
                                    onDeleteMessage = viewModel::deleteMessage,
                                    onLoadEarlier = { viewModel.loadEarlier(openChatId) },
                                    onReact = viewModel::react,
                                    onEnableStoreForward = { viewModel.updateSettings { copy(network = network.copy(storeForward = true)) } },
                                    onOpenConnectionSettings = { settingsOpen = true },
                                    insight = viewModel::insight,
                                    attaching = attaching,
                                    onSendPicked = { uris, replyToId, onFirstSent -> viewModel.sendPicked(openChatId, uris, replyToId, onFirstSent) },
                                    onSendCapturedPhoto = { file, replyToId, onFirstSent -> viewModel.sendCapturedPhoto(openChatId, file, replyToId, onFirstSent) },
                                    onCancelAttach = viewModel::cancelAttach,
                                    onAttachErrorShown = viewModel::attachErrorShown,
                                    onRetryCapture = viewModel::retryCapturedPhoto,
                                    onConnectBluetooth = {
                                        if (!settings.network.transportMode.allowsBluetooth) {
                                            bluetoothNotice("Bluetooth is disabled by the current connection settings.")
                                        } else if (pendingBluetoothChat == null) {
                                            if (AndroidBleEnvironment(context).availability() == BleAvailability.NEEDS_PERMISSION) {
                                                pendingBluetoothChat = openChatId
                                                bluetoothPermission.launch(BlePermissions.required())
                                            } else {
                                                continueBluetooth(openChatId)
                                            }
                                        }
                                    },
                                )
                            }
                        }
                    }
                }
                else -> chatList()
            }
        }
        }
        }
        }
    }

    if (ready && state != null) {
            if (channelsOpen) {
                com.duochat.app.ui.ChannelsDialog(
                    channels = state.channels,
                    joinState = channelJoin,
                    locationChannelsAllowed = settings.network.transportMode != TransportMode.PRIVATE_NETWORK,
                    onJoin = viewModel::joinChannel,
                    onLeave = { id ->
                        viewModel.leaveChannel(id) { result ->
                            result.onSuccess { if (route == "chat:$id") route = HOME }
                                .onFailure { android.widget.Toast.makeText(context, it.message ?: "Could not leave this channel.", android.widget.Toast.LENGTH_SHORT).show() }
                        }
                    },
                    onOpen = { id -> route = "chat:$id" },
                    onDismiss = { channelsOpen = false; viewModel.dismissChannelJoin() },
                    savedAreas = settings.savedLocationAreas,
                    onToggleSavedArea = viewModel::toggleSavedLocationArea,
                )
            }

            friendDialog?.let { uid ->
                val friend = state.contacts.firstOrNull { it.uid == uid }
                if (friend == null) {
                    friendDialog = null
                } else {
                    FriendDetailsDialog(
                        friend = friend,
                        onDismiss = { friendDialog = null },
                        onRename = { name, done -> viewModel.renameFriend(uid, name, done) },
                        onChecked = { viewModel.markChecked(uid) },
                        onRemove = { done -> viewModel.removeFriend(uid) { r -> r.onSuccess { route = HOME }; done(r) } },
                        onRepair = { done -> viewModel.repairFriend(uid, done) },
                    )
                }
            }

            if (settingsOpen) {
                SettingsDialog(
                    fileTransferTool = viewModel::chatTool,
                    wakeMailboxes = { viewModel.chatTool("wake_mailboxes", "", "").getOrThrow() },
                    state = state,
                    settings = settings,
                    onDismiss = { settingsOpen = false },
                    onRequestNotifications = requestNotifications,
                    onUpdateSettings = viewModel::updateSettings,
                    onSetQuietHours = viewModel::setQuietHours,
                    insight = viewModel::insight,
                    diagnosticsJson = viewModel::diagnosticsJson,
                    selfTestJson = viewModel::selfTestJson,
                    privateNetworks = {
                        com.duochat.app.ui.PrivateNetworksSection(viewModel) { route = HOME }
                    },
                    phoneTestTools = {
                        com.duochat.app.ui.PhoneTestTools(state.contacts, viewModel::runPhoneDiagnostics)
                    },
                    diagStatus = viewModel::diagStatusJson,
                    diagExport = viewModel::diagExport,
                    onDiagClear = viewModel::diagClear,
                    onSetDiagEnabled = viewModel::setDiagEnabled,
                    onSetSecureScreen = viewModel::setSecureScreen,
                    onSetSyncMedia = viewModel::setSyncMedia,
                    storageByChatJson = viewModel::storageByChatJson,
                    onClearLocalData = viewModel::clearLocalData,
                    onDeleteMessages = { ids -> ids.forEach { viewModel.deleteMessage(it, false) } },
                    onOpenManual = {
                        settingsOpen = false
                        manualOpen = true
                    },
                    onOpenNuke = { nukeOpen = true },
                    onExportBackup = viewModel::exportBackup,
                    onImportBackup = viewModel::importBackup,
                    onStartDeviceLink = viewModel::startDeviceLink,
                    onHostScannedLink = viewModel::hostScannedLink,
                    onConfirmDeviceLink = viewModel::confirmDeviceLink,
                    onCancelDeviceLink = viewModel::cancelDeviceLink,
                    onDeviceRemoval = viewModel::deviceRemoval,
                    onSyncNow = viewModel::syncNow,
                )
            }

            if (manualOpen) {
                ManualConnectDialog(
                    state = state,
                    onDismiss = {
                        if (!state.manual.connected) viewModel.cancelManual()
                        manualOpen = false
                    },
                    onConfirmPeer = {
                        viewModel.confirmManual()
                        manualOpen = false
                    },
                    onCreateOffer = viewModel::createManualOffer,
                    onApplyAnswer = viewModel::applyManualAnswer,
                    onAcceptOffer = viewModel::acceptManualOffer,
                )
            }
    }

    if (privateNetworksOpen && !locked) {
        com.duochat.app.ui.PrivateNetworksRecoveryDialog(viewModel) { privateNetworksOpen = false }
    }

    val crash by viewModel.crash.collectAsStateWithLifecycle()
    if (!locked) crash?.let { notice ->
        androidx.compose.material3.AlertDialog(
            onDismissRequest = viewModel::dismissCrash,
            title = { androidx.compose.material3.Text(if (notice.survived) "PrivCord hit an error" else "PrivCord closed unexpectedly") },
            text = {
                androidx.compose.foundation.layout.Column {
                    androidx.compose.material3.Text(
                        (if (notice.radioTurnedOff) "Bluetooth was turned off so the app could open. You can turn it back on in Settings. " else "") +
                            "Copy the details (or take a screenshot) and send them to whoever builds the app, so it can be fixed. " +
                            "They contain no messages or names." +
                            (if (notice.survived) " The app kept running." else " The app starts once you close this."),
                    )
                    // The details themselves, readable and scrollable, so a screenshot works even if copying does not.
                    androidx.compose.foundation.text.selection.SelectionContainer {
                        androidx.compose.material3.Text(
                            notice.details.take(4000),
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace),
                            modifier = Modifier
                                .padding(top = 12.dp)
                                .heightIn(max = 220.dp)
                                .verticalScroll(androidx.compose.foundation.rememberScrollState()),
                        )
                    }
                }
            },
            confirmButton = {
                androidx.compose.material3.TextButton(onClick = {
                    val clipboard = context.getSystemService(android.content.ClipboardManager::class.java)
                    clipboard?.setPrimaryClip(android.content.ClipData.newPlainText("PrivCord crash", notice.details))
                    viewModel.dismissCrash()
                }) { androidx.compose.material3.Text("Copy details") }
            },
            dismissButton = { androidx.compose.material3.TextButton(onClick = viewModel::dismissCrash) { androidx.compose.material3.Text("OK") } },
        )
    }

    if (!locked && (nukeOpen || killSwitchReport != null)) {
        NukeDialog(
            autoRun = panic,
            onDismiss = { nukeOpen = false },
            onRun = { viewModel.runNuke() },
            report = killSwitchReport,
            onDone = {
                nukeOpen = false
                panic = false
                route = HOME
                viewModel.acknowledgeKillSwitch()
            },
        )
    }
}

/** Whether the conversation or group a route points at still exists (other routes always do). */
internal fun exists(state: com.duochat.app.data.ChatState, route: String): Boolean = when {
    route.startsWith("chat:") -> route.removePrefix("chat:").let { id ->
        id.isNotEmpty() && (id == state.uid || state.contacts.any { it.uid == id } ||
            state.groups.any { it.groupId == id } || state.channels.any { it.id == id })
    }
    route.startsWith("group:") -> state.groups.any { it.groupId == route.removePrefix("group:") }
    else -> true
}
