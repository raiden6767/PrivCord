package com.duochat.app.ui

import android.graphics.Color as AndroidColor
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Build
import androidx.compose.material.icons.filled.Cloud
import androidx.compose.material.icons.filled.Devices
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Palette
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.Wifi
import androidx.compose.foundation.selection.toggleable
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.Shield
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material.icons.filled.DeleteForever
import androidx.compose.material.icons.filled.AutoAwesome
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import kotlinx.coroutines.launch
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.coerceAtLeast
import androidx.compose.ui.unit.coerceIn
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.window.Dialog
import com.duochat.app.AppConfig
import com.duochat.app.ble.BlePermissions
import com.duochat.app.data.ACCENTS
import com.duochat.app.data.CLASSIC_PALETTE
import com.duochat.app.data.THEMES
import com.duochat.app.data.BluetoothStatus
import com.duochat.app.data.AppSettings
import com.duochat.app.data.ChatState
import com.duochat.app.data.NetworkConfig
import com.duochat.app.data.hasTurn
import com.duochat.app.data.SignalingConfig
import com.duochat.app.data.TurnServer

@Composable
fun SettingsDialog(
    state: ChatState,
    settings: AppSettings,
    onDismiss: () -> Unit,
    onRequestNotifications: () -> Unit,
    wakeMailboxes: suspend () -> String = { "[]" },
    fileTransferTool: (suspend (String, String, String) -> Result<String>)? = null,
    onUpdateSettings: (AppSettings.() -> AppSettings) -> Unit,
    onClearLocalData: ((Result<Unit>) -> Unit) -> Unit,
    onDeleteMessages: (List<String>) -> Unit = {},
    onSetQuietHours: (Boolean, Int, Int) -> Unit = { _, _, _ -> },
    insight: suspend (String, String) -> String = { _, _ -> "[]" },
    diagnosticsJson: suspend (String) -> String = { "{}" },
    selfTestJson: suspend () -> String = { "[]" },
    phoneTestTools: @Composable () -> Unit = {},
    privateNetworks: @Composable () -> Unit = {},
    onSetSecureScreen: (Boolean) -> Unit = {},
    onSetSyncMedia: (Boolean) -> Unit = {},
    storageByChatJson: suspend () -> String = { "[]" },
    onOpenManual: () -> Unit,
    onOpenNuke: () -> Unit,
    onExportBackup: (String, (Result<String>) -> Unit) -> Unit = { _, _ -> },
    onImportBackup: (String, String, (Result<String>) -> Unit) -> Unit = { _, _, _ -> },
    onStartDeviceLink: ((Result<String>) -> Unit) -> Unit = { it(Result.failure(IllegalStateException("Not available."))) },
    onHostScannedLink: (String, (Result<Unit>) -> Unit) -> Unit = { _, done -> done(Result.failure(IllegalStateException("Not available."))) },
    onConfirmDeviceLink: (Boolean) -> Unit = {},
    onCancelDeviceLink: () -> Unit = {},
    onSyncNow: ((Result<Unit>) -> Unit) -> Unit = { done -> done(Result.failure(IllegalStateException("Sync is unavailable."))) },
    onDeviceRemoval: (com.duochat.app.data.DeviceRemoval, (Result<Unit>) -> Unit) -> Unit = { _, done -> done(Result.failure(IllegalStateException("Not available."))) },
    diagStatus: suspend () -> String = { "{}" },
    diagExport: suspend (String) -> String = { "" },
    onDiagClear: suspend () -> Unit = {},
    onSetDiagEnabled: suspend (Boolean) -> Unit = {},
) {
    var linking by remember { mutableStateOf(false) }
    var displayName by remember { mutableStateOf(settings.displayName) }
    var nameStatus by remember { mutableStateOf<String?>(null) }
    var selectedPage by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf<SettingsPage?>(null) }
    val page = selectedPage
    var stunText by remember { mutableStateOf(settings.network.stun.joinToString("\n")) }
    val firstTurn = settings.network.turn.firstOrNull()
    var turnUrls by remember { mutableStateOf(firstTurn?.urls?.joinToString("\n").orEmpty()) }
    var turnUser by remember { mutableStateOf(firstTurn?.username.orEmpty()) }
    var turnSecret by remember { mutableStateOf(firstTurn?.credential.orEmpty()) }
    var networkStatus by remember { mutableStateOf<String?>(null) }
    var nostrText by remember {
        mutableStateOf(
            settings.network.signaling.filterIsInstance<SignalingConfig.Nostr>().flatMap { it.relays }.joinToString("\n"),
        )
    }
    var relayText by remember {
        mutableStateOf(settings.network.signaling.filterIsInstance<SignalingConfig.Relay>().joinToString("\n") { it.url })
    }
    var clearConfirm by remember { mutableStateOf(false) }
    var clearStatus by remember { mutableStateOf<String?>(null) }
    var clearing by remember { mutableStateOf(false) }

    // A full page, not a floating box: settings are long, and a page reads calmer than a card over the chats.
    Dialog(
        onDismissRequest = { if (page == null) onDismiss() else selectedPage = null },
        properties = androidx.compose.ui.window.DialogProperties(
            usePlatformDefaultWidth = false,
            decorFitsSystemWindows = false,
            // This page is its own window: it needs the screen-privacy flag too.
            securePolicy = if (state.prefs.secureScreen || page == SettingsPage.PrivateNetworks || page == SettingsPage.Donny) androidx.compose.ui.window.SecureFlagPolicy.SecureOn else androidx.compose.ui.window.SecureFlagPolicy.Inherit,
        ),
    ) {
        // Sizes come from the screen, not from one phone: side room grows with the width (16 to 32 dp), the text column
        // stops at a readable width on tablets, foldables and landscape, and the room at the end follows the height.
        val screen = LocalConfiguration.current
        val sidePad = (screen.screenWidthDp * 0.06f).dp.coerceIn(16.dp, 32.dp)
        val endRoom = (screen.screenHeightDp * 0.08f).dp.coerceAtLeast(48.dp)
        val menuScroll = rememberScrollState()
        val detailScroll = rememberScrollState()
        androidx.compose.runtime.LaunchedEffect(page) { detailScroll.scrollTo(0) }
        Surface(
            modifier = Modifier.fillMaxSize(),
            color = MaterialTheme.colorScheme.background,
        ) {
          Box(
            Modifier.fillMaxSize().windowInsetsPadding(androidx.compose.foundation.layout.WindowInsets.safeDrawing),
            contentAlignment = Alignment.TopCenter,
          ) {
            Column(
                modifier = Modifier
                    .widthIn(max = 640.dp)
                    .fillMaxWidth()
                    .padding(horizontal = sidePad, vertical = 12.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (page != null) IconButton(onClick = { selectedPage = null }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back to settings")
                    }
                    Text(
                        page?.label ?: "Settings",
                        style = if (page == null) MaterialTheme.typography.headlineLarge else MaterialTheme.typography.titleLarge,
                        modifier = Modifier.weight(1f),
                    )
                    IconButton(onClick = onDismiss) {
                        Icon(Icons.Filled.Close, contentDescription = "Close settings")
                    }
                }
                Column(
                    Modifier.weight(1f).fillMaxWidth()
                        .verticalScroll(if (page == null) menuScroll else detailScroll).sectionEntrance(page),
                ) {
                if (page == null) {
                    val colors = MaterialTheme.colorScheme
                    Row(
                        Modifier.fillMaxWidth().clip(RoundedCornerShape(20.dp))
                            .background(colors.error.copy(alpha = 0.09f))
                            .clickable(role = Role.Button) { onDismiss(); onOpenNuke() }
                            .padding(horizontal = 14.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Box(Modifier.size(40.dp).background(colors.error.copy(alpha = 0.14f), CircleShape),
                            contentAlignment = Alignment.Center) {
                            Icon(Icons.Filled.DeleteForever, null, tint = colors.error)
                        }
                        Column(Modifier.weight(1f)) {
                            Text("Erase everything", style = MaterialTheme.typography.titleMedium, color = colors.error)
                            Text("This phone only", style = MaterialTheme.typography.bodySmall, color = colors.onSurface)
                        }
                        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, tint = colors.error)
                    }
                    SettingsGroup(
                        "Personal", listOf(SettingsPage.Profile, SettingsPage.Appearance, SettingsPage.Notifications),
                    ) { selectedPage = it }
                    SettingsGroup(
                        "Data and devices", listOf(SettingsPage.Privacy, SettingsPage.Devices, SettingsPage.Backup),
                    ) { selectedPage = it }
                    SettingsGroup("Chats", listOf(SettingsPage.ChatNetworks, SettingsPage.Donny)) { selectedPage = it }
                    SettingsGroup("PrivCord", listOf(SettingsPage.About)) { selectedPage = it }
                    Spacer(Modifier.height(14.dp))
                    SettingsGroup("Advanced", SettingsPage.entries.filter { it.advanced }) { selectedPage = it }
                }
                when (page) {
                    null -> Unit
                    SettingsPage.Profile -> {
                        Text(
                            "There are no accounts. Your identity is a key that lives on this phone. " +
                                "Friends see this name on your invite and in groups.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.height(10.dp))
                        DuoTextField(
                            value = displayName,
                            onValueChange = { displayName = it.take(40) },
                            label = { Text("Your name") },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Spacer(Modifier.height(8.dp))
                        Button(
                            onClick = {
                                onUpdateSettings { copy(displayName = displayName.trim()) }
                                nameStatus = "Saved. New invites and groups use this name."
                            },
                            enabled = displayName.trim() != settings.displayName,
                        ) {
                            Text("Save name")
                        }
                        nameStatus?.let {
                            Spacer(Modifier.height(6.dp))
                            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }

                        Spacer(Modifier.height(20.dp))
                    }
                    SettingsPage.Appearance -> {
                        ThemePicker(settings.palette) { palette ->
                            onUpdateSettings { copy(palette = palette) }
                        }
                        if (settings.palette == CLASSIC_PALETTE) {
                            Spacer(Modifier.height(12.dp))
                            WrapRow(8.dp) {
                                ChoiceChip("System", settings.theme == "system") {
                                    onUpdateSettings { copy(theme = "system") }
                                }
                                ChoiceChip("Dark", settings.theme == "dark") {
                                    onUpdateSettings { copy(theme = "dark") }
                                }
                                ChoiceChip("Light", settings.theme == "light") {
                                    onUpdateSettings { copy(theme = "light") }
                                }
                            }
                            Spacer(Modifier.height(12.dp))
                            Text(
                                "Accent color",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            Spacer(Modifier.height(8.dp))
                            WrapRow(4.dp) {
                                for ((label, value) in ACCENTS) {
                                    Box(
                                        modifier = Modifier
                                            .minimumInteractiveComponentSize()
                                            .size(36.dp)
                                            .clip(CircleShape)
                                            .background(parseColor(value))
                                            .border(
                                                width = if (settings.accent == value) 3.dp else 1.dp,
                                                color = if (settings.accent == value) {
                                                    MaterialTheme.colorScheme.onSurface
                                                } else {
                                                    MaterialTheme.colorScheme.outline
                                                },
                                                shape = CircleShape,
                                            )
                                            .clickable { onUpdateSettings { copy(accent = value) } },
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        if (settings.accent == value) {
                                            Icon(
                                                Icons.Filled.Check,
                                                contentDescription = label,
                                                tint = Color.White,
                                                modifier = Modifier.size(18.dp),
                                            )
                                        }
                                    }
                                }
                            }
                        }

                        Spacer(Modifier.height(20.dp))
                    }
                    SettingsPage.Notifications -> {
                        val healthCtx = LocalContext.current
                        val healthPermission = androidx.core.app.NotificationManagerCompat.from(healthCtx).areNotificationsEnabled()
                        val healthBattery = com.duochat.app.notifications.BackgroundHelp.batteryUnrestricted(healthCtx)
                        val healthMinute = java.util.Calendar.getInstance().let { it.get(java.util.Calendar.HOUR_OF_DAY) * 60 + it.get(java.util.Calendar.MINUTE) }
                        val healthQuietNow = com.duochat.app.data.inQuietNow(state.prefs.quiet, healthMinute)
                        val healthMuted = com.duochat.app.data.activeMutes(state.prefs.muteUntil)
                        val healthSignaling = when (state.signaling) {
                            com.duochat.app.signaling.SignalingStatus.IDLE -> "unconfigured"
                            com.duochat.app.signaling.SignalingStatus.CONNECTING -> "connecting"
                            com.duochat.app.signaling.SignalingStatus.ONLINE -> "online"
                            com.duochat.app.signaling.SignalingStatus.ERROR -> "offline"
                        }
                        val healthJson by androidx.compose.runtime.produceState(
                            "{}", healthSignaling, settings.notificationsEnabled, healthPermission, healthBattery, settings.keepRunning, healthQuietNow, healthMuted,
                        ) {
                            value = insight(
                                "health",
                                com.duochat.app.data.healthInput(
                                    healthSignaling, settings.notificationsEnabled, healthPermission, healthBattery, settings.keepRunning, healthQuietNow, healthMuted,
                                ),
                            )
                        }
                        com.duochat.app.data.parseHealth(healthJson)?.let { h ->
                            DeliveryHealthCard(h, onFix = { fix -> com.duochat.app.notifications.BackgroundHelp.openFix(healthCtx, fix) })
                            Spacer(Modifier.height(10.dp))
                        }
                        ToggleRow(
                            "Message notifications",
                            "Show a system notification for new messages.",
                            settings.notificationsEnabled,
                        ) { onUpdateSettings { copy(notificationsEnabled = it) } }
                        ToggleRow(
                            "Message previews",
                            "Include message text in notifications. Turn off for privacy.",
                            settings.notificationPreviews,
                            enabled = settings.notificationsEnabled,
                        ) { onUpdateSettings { copy(notificationPreviews = it) } }
                        val quiet = state.prefs.quiet
                        ToggleRow(
                            "Quiet hours",
                            "No notifications between these times, on all your devices. Messages still arrive and wait in the chat.",
                            quiet.enabled,
                            enabled = settings.notificationsEnabled,
                        ) { onSetQuietHours(it, quiet.from, quiet.to) }
                        if (quiet.enabled && settings.notificationsEnabled) {
                            val ctx = LocalContext.current
                            fun pick(initial: Int, set: (Int) -> Unit) {
                                android.app.TimePickerDialog(ctx, { _, h, m -> set(h * 60 + m) }, initial / 60, initial % 60, true).show()
                            }
                            WrapRow(8.dp) {
                                FilledTonalButton(onClick = { pick(quiet.from) { v -> onSetQuietHours(true, v, quiet.to) } }) {
                                    Text("From ${com.duochat.app.data.minutesLabel(quiet.from)}")
                                }
                                FilledTonalButton(onClick = { pick(quiet.to) { v -> onSetQuietHours(true, quiet.from, v) } }) {
                                    Text("Until ${com.duochat.app.data.minutesLabel(quiet.to)}")
                                }
                            }
                        }
                        Spacer(Modifier.height(8.dp))
                        if (healthPermission) {
                            Text(
                                "Android allows PrivCord to show notifications.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        } else {
                            FilledTonalButton(onClick = onRequestNotifications) {
                                Icon(
                                    Icons.Filled.Notifications,
                                    contentDescription = null,
                                    modifier = Modifier.size(16.dp),
                                )
                                Spacer(Modifier.width(8.dp))
                                Text("Allow notifications")
                            }
                        }
                        val bgContext = LocalContext.current
                        BatteryAndDelivery(settings, onUpdateSettings, wakeMailboxes)
                        Text(
                            "With store-and-forward on, encrypted messages can wait on the relay for up to 7 days.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        if (settings.keepRunning) {
                            val unrestricted = com.duochat.app.notifications.BackgroundHelp.batteryUnrestricted(bgContext)
                            FilledTonalButton(onClick = { com.duochat.app.notifications.BackgroundHelp.askBatteryUnrestricted(bgContext) }) {
                                Text(if (unrestricted) "Battery: unrestricted ✓" else "Allow unrestricted battery use")
                            }
                            FilledTonalButton(onClick = { com.duochat.app.notifications.BackgroundHelp.openMakerBackgroundSettings(bgContext) }) {
                                Text("Allow autostart (phone settings)")
                            }
                        }

                        Spacer(Modifier.height(20.dp))
                    }
                    SettingsPage.Privacy -> {
                        val staleCount = state.devices.count { it.stale }
                        // Read before the checkup: with no screen lock on the phone the app lock cannot work, so the
                        // checkup must neither count it as on nor offer to turn it on.
                        val appContext = LocalContext.current
                        val lockAvailable = remember { com.duochat.app.security.AppLock.available(appContext) }
                        // Include a completed automatic backup, even if it ran while nobody was in Settings.
                        val lastBackup = maxOf(settings.lastBackupAt, com.duochat.app.data.AutoBackup.lastAt(appContext))
                        val checkupJson by androidx.compose.runtime.produceState(
                            "[]", settings.appLock && lockAvailable, lastBackup, com.duochat.app.data.hidesIp(settings.network), settings.notificationPreviews,
                            settings.groupOnly, settings.panicWipe, staleCount,
                        ) {
                            value = insight(
                                "checkup",
                                com.duochat.app.data.checkupInput(
                                    settings.appLock && lockAvailable, lastBackup, com.duochat.app.data.hidesIp(settings.network), !settings.notificationPreviews,
                                    settings.groupOnly, settings.panicWipe, staleCount,
                                ),
                            )
                        }
                        PrivacyCheckupCard(
                            items = com.duochat.app.data.parseCheckup(checkupJson),
                            canTurnOn = if (lockAvailable) setOf("lock", "previews", "grouponly", "panic") else setOf("previews", "grouponly", "panic"),
                            onTurnOn = { id ->
                                onUpdateSettings {
                                    when (id) {
                                        "lock" -> copy(appLock = true)
                                        "previews" -> copy(notificationPreviews = false)
                                        "grouponly" -> copy(groupOnly = true)
                                        "panic" -> copy(panicWipe = true)
                                        else -> this
                                    }
                                }
                            },
                        )
                        Spacer(Modifier.height(12.dp))
                        ToggleRow(
                            title = "Lock with fingerprint, face or screen lock",
                            description = if (lockAvailable) {
                                "Ask for it every time PrivCord opens, and again after it has been out of sight for ${com.duochat.app.security.AppLock.GRACE_MS / 1000} seconds. It keeps other people who pick up your phone out; it does not replace the encryption of your chats."
                            } else {
                                "Not available: set a screen lock (PIN, pattern or password) or a fingerprint in your phone's settings first."
                            },
                            checked = settings.appLock && lockAvailable,
                            enabled = lockAvailable,
                            onChange = { value ->
                                if (value) {
                                    onUpdateSettings { copy(appLock = true) }
                                } else {
                                    // Turning it off needs the same proof as opening the app.
                                    // Inside a Dialog the context is a ContextThemeWrapper, not the activity: unwrap it. With no
                                    // activity there is no prompt, so the lock stays on (never turned off without proof).
                                    val activity = generateSequence(appContext) { (it as? android.content.ContextWrapper)?.baseContext }
                                        .firstNotNullOfOrNull { it as? androidx.fragment.app.FragmentActivity }
                                    if (activity != null) {
                                        com.duochat.app.security.AppLock.prompt(activity, "Turn off app lock") { ok, _ ->
                                            if (ok) onUpdateSettings { copy(appLock = false) }
                                        }
                                    }
                                }
                            },
                        )
                        Spacer(Modifier.height(10.dp))
                        ToggleRow(
                            "Hide the app from screenshots and the app switcher",
                            "Screenshots, screen recordings and the recent-apps preview show a blank screen. Applies to your chats, on every device you link.",
                            state.prefs.secureScreen,
                        ) { on -> onSetSecureScreen(on) }
                        Spacer(Modifier.height(10.dp))
                        ToggleRow(
                            "Sync files and voice messages",
                            "Copies photos, files and voice messages to linked devices. Turning this off pauses future transfers; existing copies stay on each device.",
                            state.prefs.syncMedia,
                        ) { on -> onSetSyncMedia(on) }
                        Spacer(Modifier.height(14.dp))
                        run {
                        ToggleRow(
                            title = "Stay group-only with people I meet in groups",
                            description = "You still read and reply in the groups you share, but nobody you only know through a group can message you directly, and you cannot message them, unless you swap invites yourselves.",
                            checked = settings.groupOnly,
                            onChange = { value -> onUpdateSettings { copy(groupOnly = value) } },
                        )
                        Spacer(Modifier.height(10.dp))
                        ToggleRow(
                            title = "Let people from my groups ask to chat",
                            description = "They see a Request to chat button next to your name. You get the request in the app (it waits a week) and decide. Off: nobody can ask, and they are not told. Swapping invites still works.",
                            checked = settings.acceptRequests,
                            onChange = { value -> onUpdateSettings { copy(acceptRequests = value) } },
                        )
                        Spacer(Modifier.height(10.dp))
                        ToggleRow(
                            "Panic wipe",
                            "Tap the \"Chats\" title on the home screen three times quickly and everything on this phone is erased at once, with no confirmation. Your 12 recovery words are the only way back, so keep them somewhere safe first.",
                            settings.panicWipe,
                        ) { on -> onUpdateSettings { copy(panicWipe = on) } }
                                        }
                        Spacer(Modifier.height(20.dp))

                        SectionTitle("Your data")
                        Text(
                            "Clear messages from this phone while keeping your friends and groups. Copies on your friends’ devices stay there.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.height(10.dp))
                        if (clearConfirm) {
                            WrapRow(8.dp) {
                                Button(
                                    onClick = {
                                        clearing = true
                                        onClearLocalData { result ->
                                            clearing = false
                                            clearConfirm = false
                                            clearStatus = result.fold(
                                                onSuccess = { "All messages cleared." },
                                                onFailure = { it.message ?: "Could not clear the messages." },
                                            )
                                        }
                                    },
                                    enabled = !clearing,
                                ) {
                                    if (clearing) {
                                        CircularProgressIndicator(
                                            modifier = Modifier.size(15.dp),
                                            strokeWidth = 2.dp,
                                        )
                                        Spacer(Modifier.width(8.dp))
                                    }
                                    Text("Yes, clear all messages")
                                }
                                TextButton(onClick = { clearConfirm = false }) {
                                    Text("Cancel")
                                }
                            }
                        } else {
                            FilledTonalButton(onClick = { clearConfirm = true }) {
                                Text("Clear all messages")
                            }
                        }
                        clearStatus?.let {
                            Spacer(Modifier.height(6.dp))
                            Text(
                                it,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        Spacer(Modifier.height(20.dp))
                    }
                    SettingsPage.Devices -> {
                        if (fileTransferTool != null) FileTransferSettings(fileTransferTool)
                        val devicesLine by androidx.compose.runtime.produceState<String?>(null, state.devices) {
                            value = com.duochat.app.data.parseDevicesLine(insight("devices_summary", com.duochat.app.data.devicesInput(state.devices)))
                        }
                        devicesLine?.let {
                            DevicesStrip(it)
                            Spacer(Modifier.height(10.dp))
                        }
                        DevicesSection(state, onLinkNew = { onCancelDeviceLink(); linking = true }, onRemoval = onDeviceRemoval, onSyncNow = onSyncNow)
                        if (linking) {
                            LinkHostDialog(
                                state = state,
                                onStart = onStartDeviceLink,
                                onScanned = onHostScannedLink,
                                onConfirm = onConfirmDeviceLink,
                                onCancel = onCancelDeviceLink,
                                onClose = { linking = false },
                            )
                        }

                        Spacer(Modifier.height(20.dp))
                    }
                    SettingsPage.Backup -> {
                        BackupSection(onExportBackup, onImportBackup) {
                            onUpdateSettings { copy(lastBackupAt = System.currentTimeMillis()) }
                        }
                        Spacer(Modifier.height(20.dp))
                    }
                    SettingsPage.About -> {
                        SectionTitle("Updates")
                        ToggleRow(
                            "Check for updates",
                            "Looks for a new version when the app starts, when you come back to it, and about every ${com.duochat.app.data.AppUpdate.RECHECK_MS / 3_600_000} hours while it is open, and offers to install it. This contacts GitHub, which can see your IP address, so it stays off while Hide my IP or Tor mode is on.",
                            settings.updateChecks,
                        ) { onUpdateSettings { copy(updateChecks = it) } }
                        UpdateCheckRow(settings.network)
                        Spacer(Modifier.height(20.dp))

                        SectionTitle("About PrivCord")
                        Text(
                            "Private messaging for friends and groups, with no accounts and no server.",
                            style = MaterialTheme.typography.bodyMedium,
                        )
                        Spacer(Modifier.height(6.dp))
                        DetailRow("Version", com.duochat.app.BuildConfig.VERSION_NAME)
                        DetailRow("Created by", AppConfig.CREATED_BY)
                        DetailRow("License", AppConfig.LICENSE_SHORT)
                        Spacer(Modifier.height(12.dp))
                        Text(
                            "Connections use a challenge-response identity proof, and you can compare a safety " +
                                "number with a friend. No accounts and no analytics.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    SettingsPage.ChatNetworks -> {
                        ToggleRow(
                            "BitChat",
                            "Show BitChat in Chats and allow Nearby BitChat to connect.",
                            settings.bitChatEnabled,
                        ) { onUpdateSettings { copy(bitChatEnabled = it) } }
                        ToggleRow(
                            "Matrix",
                            "Show Matrix in Chats and allow homeserver connections.",
                            settings.matrixEnabled,
                        ) { onUpdateSettings { copy(matrixEnabled = it) } }
                    }
                    SettingsPage.Donny -> DonnySettings(settings.donnyConnection) { connection ->
                        onUpdateSettings { copy(donnyConnection = connection) }
                    }
                    SettingsPage.PrivateNetworks -> privateNetworks()
                    SettingsPage.Connection -> if (settings.network.transportMode == com.duochat.app.data.TransportMode.PRIVATE_NETWORK) {
                        Text("This profile uses its private relay. Manage your selection in Private networks.")
                        TextButton(onClick = { selectedPage = SettingsPage.PrivateNetworks }) { Text("Private networks") }
                    } else {
                        Text(
                            "Friends reconnect automatically whenever you are both online. Nothing here needs changing for that to work.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.height(8.dp))
                        // The same words, in the same order, as the Windows app's Connection page.
                        Text(
                            when (state.signaling) {
                                com.duochat.app.signaling.SignalingStatus.ONLINE -> "Online. Friends can find you."
                                com.duochat.app.signaling.SignalingStatus.CONNECTING -> "Connecting…"
                                com.duochat.app.signaling.SignalingStatus.IDLE -> "No connection service is on. Only Bluetooth and open connections work."
                                com.duochat.app.signaling.SignalingStatus.ERROR -> "Could not reach the connection service. Retrying."
                            },
                            style = MaterialTheme.typography.titleSmall,
                        )
                        Text(
                            "${state.linkCount} of ${state.contacts.size} friends connected" +
                                if (state.queuedCount > 0) " · ${state.queuedCount} message${if (state.queuedCount == 1) "" else "s"} waiting" else "",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            "Signaling online means devices can find each other; it does not prove a live data path is working. Open a chat's delivery details to see its actual route. A reachable TURN server may be needed on restrictive networks; store-and-forward can queue messages but does not carry live files.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.height(8.dp))
                        val hostsJson by androidx.compose.runtime.produceState("[]", settings.network, settings.updateChecks) {
                            value = insight("hosts", com.duochat.app.data.hostsInput(settings.network, settings.updateChecks))
                        }
                        NetworkHostsCard(com.duochat.app.data.parseHosts(hostsJson))
                        Spacer(Modifier.height(8.dp))
                        DetailRow("Your ID", state.uid.take(16) + "…", monospace = true)
                        Text(
                            "PrivCord stays connected to at most 30 friends at once; beyond that the rest connect when others drop.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.height(10.dp))
                        FilledTonalButton(onClick = onOpenManual) {
                            Text("Connect with a code (no internet)")
                        }
                        Spacer(Modifier.height(4.dp))
                        Text(
                            "There is no server to introduce your devices. One of you creates a code, " +
                                "the other pastes it and sends back a reply code. Once connected, " +
                                "messages go straight between your devices.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )


                            Spacer(Modifier.height(14.dp))
                            BluetoothBlock(state.bluetooth)
                            Spacer(Modifier.height(14.dp))
                            val meshContext = LocalContext.current
                            val meshPermission = androidx.activity.compose.rememberLauncherForActivityResult(
                                androidx.activity.result.contract.ActivityResultContracts.RequestMultiplePermissions(),
                            ) { if (BlePermissions.granted(meshContext)) onUpdateSettings { copy(mesh = true) } }
                            ToggleRow(
                                title = "Bluetooth mesh (relay for nearby phones)",
                                description = "Relay messages through nearby PrivCord phones without internet. Uses more battery and makes your phone visible as a nearby PrivCord device." +
                                    when {
                                        settings.network.transportMode == com.duochat.app.data.TransportMode.INTERNET_ONLY -> " Paused in Internet only."
                                        settings.network.transportMode == com.duochat.app.data.TransportMode.BATTERY_SAVER -> " Paused in Battery saver."
                                        settings.mesh -> " Nearby phones linked: ${state.meshLinks}."
                                        else -> ""
                                    },
                                checked = settings.mesh,
                                onChange = { on ->
                                    if (!on) onUpdateSettings { copy(mesh = false) }
                                    else if (BlePermissions.granted(meshContext)) onUpdateSettings { copy(mesh = true) }
                                    else meshPermission.launch(BlePermissions.required())
                                },
                            )
                            Spacer(Modifier.height(14.dp))
                            MyServerBlock(settings, onUpdateSettings)
                            Spacer(Modifier.height(14.dp))
                            SectionTitle("Communication Mode")
                        Text("How PrivCord reaches your friends. Automatic tries Bluetooth when someone is close and the internet otherwise.", style = MaterialTheme.typography.bodySmall)
                        Spacer(Modifier.height(4.dp))
                        WrapRow(6.dp) {
                            ChoiceChip("Automatic", settings.network.transportMode == com.duochat.app.data.TransportMode.AUTOMATIC) {
                                onUpdateSettings { copy(network = network.copy(transportMode = com.duochat.app.data.TransportMode.AUTOMATIC)) }
                            }
                            ChoiceChip("Battery saver", settings.network.transportMode == com.duochat.app.data.TransportMode.BATTERY_SAVER) {
                                onUpdateSettings { copy(network = network.copy(transportMode = com.duochat.app.data.TransportMode.BATTERY_SAVER)) }
                            }
                            ChoiceChip("Offline only", settings.network.transportMode == com.duochat.app.data.TransportMode.OFFLINE_ONLY) {
                                onUpdateSettings { copy(network = network.copy(transportMode = com.duochat.app.data.TransportMode.OFFLINE_ONLY)) }
                            }
                            ChoiceChip("Bluetooth only", settings.network.transportMode == com.duochat.app.data.TransportMode.BLUETOOTH_ONLY) {
                                onUpdateSettings { copy(network = network.copy(transportMode = com.duochat.app.data.TransportMode.BLUETOOTH_ONLY)) }
                            }
                            ChoiceChip("Internet only", settings.network.transportMode == com.duochat.app.data.TransportMode.INTERNET_ONLY) {
                                onUpdateSettings { copy(network = network.copy(transportMode = com.duochat.app.data.TransportMode.INTERNET_ONLY)) }
                            }
                        }
                        if (settings.network.transportMode == com.duochat.app.data.TransportMode.BATTERY_SAVER) {
                            Text("Pauses automatic Bluetooth searches and mesh relay. You can still connect over Bluetooth manually.", style = MaterialTheme.typography.bodySmall)
                        }
                        if (settings.network.transportMode == com.duochat.app.data.TransportMode.OFFLINE_ONLY) {
                            Text("Uses paired Bluetooth and local Wi-Fi between linked devices. Internet messaging is paused.", style = MaterialTheme.typography.bodySmall)
                        }
                        Spacer(Modifier.height(8.dp))
                        SectionTitle("Network")
                        Text(
                            "STUN only tells your device its public address; no messages pass through " +
                                "it. TURN relays your already end-to-end encrypted connection when no " +
                                "direct path exists (strict NAT or firewalls). Both are optional. " +
                                "Changes apply to the next connection.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.height(8.dp))
                        DuoTextField(
                            value = nostrText,
                            onValueChange = { nostrText = it },
                            label = { Text("Signaling: Nostr relays (finds your friend; one per line)") },
                            minLines = 2,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Spacer(Modifier.height(8.dp))
                        DuoTextField(
                            value = relayText,
                            onValueChange = { relayText = it },
                            label = { Text("Signaling: your own PrivCord relay (one per line)") },
                            minLines = 1,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Text(
                            "Signaling status: ${signalingWords(state.signaling)}. Leave both empty to use connection codes only. " +
                                "Use wss:// addresses (Android blocks plain ws://). Signaling only carries sealed, signed " +
                                "connection setup, never messages.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.height(8.dp))
                        DuoTextField(
                            value = stunText,
                            onValueChange = { stunText = it },
                            label = { Text("STUN servers (one per line, stun:host:port)") },
                            minLines = 2,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Spacer(Modifier.height(8.dp))
                        DuoTextField(
                            value = "",
                            onValueChange = { pasted ->
                                com.duochat.app.data.TurnShare.parse(pasted)?.let { t ->
                                    turnUrls = t.urls.joinToString("\n"); turnUser = t.username; turnSecret = t.credential
                                }
                            },
                            label = { Text("Paste a relay setup line (PRIVCORD-TURN1:…)") },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Spacer(Modifier.height(8.dp))
                        DuoTextField(
                            value = turnUrls,
                            onValueChange = { turnUrls = it },
                            label = { Text("TURN URLs (turn:host:port or turns:…)") },
                            minLines = 1,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Spacer(Modifier.height(8.dp))
                        DuoTextField(
                            value = turnUser,
                            onValueChange = { turnUser = it },
                            label = { Text("TURN username") },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Spacer(Modifier.height(8.dp))
                        DuoTextField(
                            value = turnSecret,
                            onValueChange = { turnSecret = it },
                            label = { Text("TURN password") },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        if (com.duochat.app.p2p.hasBuiltinTurn) ToggleRow(
                            "PrivCord relay when a direct link fails",
                            "Some networks block direct connections. The relay then passes the encrypted traffic on; it cannot read it.",
                            settings.network.builtinTurn,
                        ) { onUpdateSettings { copy(network = network.copy(builtinTurn = it)) } }
                        // Two levels of hiding this phone's address: from friends (a TURN relay carries every link), or from
                        // everyone (Tor; slower, no live links).
                        val turnAvailable = settings.network.hasTurn
                        ToggleRow(
                            "Hide my IP address from friends",
                            if (turnAvailable) {
                                "Every connection goes through a relay (TURN), so friends only ever see the relay's address. " +
                                    "A little slower. The relay sees your address, not your messages."
                            } else {
                                "Needs a relay (TURN) server, and none is set up. Add one below, or use Private mode (Tor), which needs none."
                            },
                            // Shown as it is stored: left on after its relay was removed, it still blocks every link and
                            // update checks, so it must stay on screen and switchable off.
                            settings.network.forceRelay,
                            enabled = (turnAvailable || settings.network.forceRelay) && !settings.network.torMode,
                        ) { onUpdateSettings { copy(network = network.copy(forceRelay = it)) } }
                        ToggleRow(
                            "Private mode (Tor): hide my IP from everyone",
                            "Messages go only through Tor and the relays, so neither friends nor relays learn this phone's " +
                                "address. Needs the free Orbot app running. Messages take a few seconds; live connections " +
                                "and sending files are off. Bluetooth still works.",
                            settings.network.torMode,
                        ) { onUpdateSettings { copy(network = network.copy(torMode = it)) } }
                        ToggleRow(
                            "Store-and-forward (messages while your friend is offline)",
                            "Sends each message, encrypted for your friend, to the relays above so it arrives when they come " +
                                "online. On by default, so messages and new friends arrive even when the two phones are never online together. Each message is sealed to a one-time key your friend's device erases after opening it, " +
                                "so a stolen phone cannot open it later; when those keys run out a standing key (replaced weekly) is used. " +
                                "The relays see that a sealed message for a mailbox arrived, not what it says.",
                            settings.network.storeForward,
                        ) { onUpdateSettings { copy(network = network.copy(storeForward = it)) } }
                        ToggleRow(
                            "Connect automatically over Bluetooth",
                            "Look for nearby friends after you allow Bluetooth in a chat.",
                            settings.network.bluetooth,
                        ) { onUpdateSettings { copy(network = network.copy(bluetooth = it)) } }
                        Spacer(Modifier.height(4.dp))
                        WrapRow(8.dp) {
                            Button(
                                onClick = {
                                    val urls = NetworkConfig.parseTurnUrls(turnUrls)
                                    val hasTurnInput = turnUrls.isNotBlank() || turnUser.isNotBlank() || turnSecret.isNotBlank()
                                    val nostrLines = nostrText.split('\n', ',', ' ').map { it.trim() }.filter { it.isNotEmpty() }
                                    val relayLines = relayText.split('\n', ',', ' ').map { it.trim() }.filter { it.isNotEmpty() }
                                    val badWs = (nostrLines + relayLines).firstOrNull { !NetworkConfig.isWsUrl(it) }
                                    if (badWs != null) {
                                        networkStatus = "Not a ws:// or wss:// address: $badWs"
                                    } else if (hasTurnInput && (urls.isEmpty() || turnUser.isBlank() || turnSecret.isBlank())) {
                                        networkStatus = "TURN needs at least one turn:/turns: URL, a username and a credential."
                                    } else {
                                        val turn = if (urls.isEmpty()) {
                                            emptyList()
                                        } else {
                                            listOf(TurnServer(urls, turnUser.trim(), turnSecret))
                                        }
                                        onUpdateSettings {
                                            copy(
                                                network = network.copy(
                                                    stun = NetworkConfig.parseStunList(stunText),
                                                    turn = turn,
                                                    signaling = buildList {
                                                        if (nostrLines.isNotEmpty()) add(SignalingConfig.Nostr(nostrLines))
                                                        relayLines.forEach { add(SignalingConfig.Relay(it)) }
                                                    },
                                                ),
                                            )
                                        }
                                        networkStatus = "Saved. Applies to the next connection."
                                    }
                                },
                            ) {
                                Text("Save network settings")
                            }
                            TextButton(
                                onClick = {
                                    val defaults = AppConfig.defaultNetworkConfig()
                                    onUpdateSettings { copy(network = defaults) }
                                    stunText = defaults.stun.joinToString("\n")
                                    nostrText = defaults.signaling.filterIsInstance<SignalingConfig.Nostr>().flatMap { it.relays }.joinToString("\n")
                                    relayText = ""
                                    turnUrls = defaults.turn.firstOrNull()?.urls?.joinToString("\n").orEmpty()
                                    turnUser = defaults.turn.firstOrNull()?.username.orEmpty()
                                    turnSecret = defaults.turn.firstOrNull()?.credential.orEmpty()
                                    networkStatus = "Defaults restored."
                                },
                            ) {
                                Text("Reset to defaults")
                            }
                        }
                        networkStatus?.let {
                            Spacer(Modifier.height(6.dp))
                            Text(
                                it,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        Text(
                            "The default STUN server is a public Cloudflare server (a third " +
                                "party, which sees this phone's address when a connection starts). Clear the list to " +
                                "disable STUN; then only same-network connections work.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    SettingsPage.Diagnostics -> {
                        Text("On this phone", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        DetailRow("Messages", state.usage.messages.toString())
                        DetailRow("Friends", state.usage.contacts.toString())
                        DetailRow("Files and photos", "${state.usage.files} · " + android.text.format.Formatter.formatShortFileSize(androidx.compose.ui.platform.LocalContext.current, state.usage.fileBytes))
                        if (state.usage.syncEntries > 0) DetailRow("Kept for syncing your devices", "${state.usage.syncEntries} entries")
                        Spacer(Modifier.height(10.dp))
                        DetailRow("Platform", "Android · Kotlin/Compose")
                        DetailRow("Rust core", com.duochat.app.RustCore.status)
                        val context = androidx.compose.ui.platform.LocalContext.current
                        val probe by androidx.compose.runtime.produceState("running…") {
                            value = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default) {
                                com.duochat.app.rustcore.RustEngineProbe.run(context)
                            }
                        }
                        DetailRow("Rust engine", probe)
                        Spacer(Modifier.height(12.dp))
                        AboutTools(settings.network, insight, diagnosticsJson, selfTestJson)
                        Spacer(Modifier.height(12.dp))
                        phoneTestTools()

                        val storageJson by androidx.compose.runtime.produceState("[]", state.messages) { value = storageByChatJson() }
                        StorageByChatCard(
                            rows = com.duochat.app.data.parseStorage(storageJson) { id ->
                                state.contacts.firstOrNull { it.uid == id }?.name ?: state.groups.firstOrNull { it.groupId == id }?.name
                                    ?: state.channels.firstOrNull { it.id == id }?.let { "# ${it.name}" } ?: "Chat"
                            },
                            onDeleteFiles = onDeleteMessages,
                        )
                        Spacer(Modifier.height(20.dp))

                        SectionTitle("Diagnostic log")
                        DiagLogSection(status = diagStatus, export = diagExport, clear = onDiagClear, setEnabled = onSetDiagEnabled)
                        Spacer(Modifier.height(20.dp))

                    }
                }
                // This page is its own full-screen window, and on some phones the system does not report the navigation
                // bar to it, so the last lines would sit under the bar. Room at the end that does not depend on that.
                Spacer(Modifier.height(endRoom))
                }
            }
          }
        }
    }
}

private enum class SettingsPage(
    val label: String, val icon: ImageVector, val hint: String, val advanced: Boolean = false,
) {
    Profile("Profile", Icons.Filled.Person, "Name and identity"),
    Appearance("Appearance", Icons.Filled.Palette, "Colors and display"),
    Notifications("Notifications", Icons.Filled.Notifications, "Alerts and previews"),
    Privacy("Privacy and data", Icons.Filled.Shield, "App lock and local data"),
    Devices("Linked devices", Icons.Filled.Devices, "Pair and sync your devices"),
    Backup("Backup", Icons.Filled.Cloud, "Save and restore chats"),
    ChatNetworks("Chat networks", Icons.Filled.Wifi, "Choose which integrations appear in Chats"),
    Donny("Donny", Icons.Filled.AutoAwesome, "Set up an AI connection"),
    About("About and updates", Icons.Filled.Info, "Version and update checks"),
    Connection("Connection", Icons.Filled.Wifi, "Networks and servers", advanced = true),
    PrivateNetworks("Private networks", Icons.Filled.Lock, "Add or switch private relays", advanced = true),
    Diagnostics("Diagnostics and storage", Icons.Filled.Build, "Troubleshooting and files", advanced = true),
}

@Composable
private fun SettingsGroup(label: String, items: List<SettingsPage>, select: (SettingsPage) -> Unit) {
    val colors = MaterialTheme.colorScheme
    Text(label, Modifier.padding(start = 6.dp, top = 18.dp, bottom = 8.dp),
        style = MaterialTheme.typography.labelLarge, color = accentInk())
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(20.dp)).background(colors.surfaceContainer)) {
        items.forEachIndexed { index, item ->
            if (index > 0) HorizontalDivider(Modifier.padding(start = 66.dp), color = colors.outlineVariant)
            Row(
                Modifier.fillMaxWidth().clickable(role = Role.Button) { select(item) }
                    .padding(horizontal = 14.dp, vertical = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Box(Modifier.size(40.dp).background(colors.primaryContainer, CircleShape), contentAlignment = Alignment.Center) {
                    Icon(item.icon, null, Modifier.size(21.dp), tint = colors.onPrimaryContainer)
                }
                Column(Modifier.weight(1f)) {
                    Text(item.label, style = MaterialTheme.typography.titleMedium)
                    Text(item.hint, style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
                }
                Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, tint = colors.onSurfaceVariant)
            }
        }
    }
}

private fun signalingWords(s: com.duochat.app.signaling.SignalingStatus) = when (s) {
    com.duochat.app.signaling.SignalingStatus.IDLE -> "not set up"
    com.duochat.app.signaling.SignalingStatus.CONNECTING -> "connecting"
    com.duochat.app.signaling.SignalingStatus.ONLINE -> "online"
    com.duochat.app.signaling.SignalingStatus.ERROR -> "could not connect"
}

@Composable
private fun SectionTitle(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.titleLarge,
        modifier = Modifier.padding(top = 12.dp, bottom = 10.dp),
    )
}

@Composable
private fun DetailRow(label: String, value: String, monospace: Boolean = false) {
    Row(
        modifier = Modifier.fillMaxWidth().padding(vertical = 3.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Text(
            label,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.weight(0.42f).padding(end = 12.dp),
        )
        Text(
            value,
            style = MaterialTheme.typography.bodySmall,
            fontFamily = if (monospace) FontFamily.Monospace else null,
            modifier = Modifier.weight(0.58f),
        )
    }
}

@Composable
internal fun ToggleRow(
    title: String,
    description: String,
    checked: Boolean,
    enabled: Boolean = true,
    onChange: (Boolean) -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth().heightIn(min = 56.dp)
            .toggleable(checked, enabled = enabled, role = Role.Switch, onValueChange = onChange)
            .padding(vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f).padding(end = 16.dp)) {
            Text(title, style = MaterialTheme.typography.titleMedium)
            Text(
                description,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Switch(
            checked = checked,
            onCheckedChange = null,
            enabled = enabled,
        )
    }
}

@Composable
private fun ChoiceChip(label: String, selected: Boolean, onClick: () -> Unit) {
    Surface(
        shape = RoundedCornerShape(20.dp),
        color = if (selected) {
            MaterialTheme.colorScheme.onBackground
        } else {
            MaterialTheme.colorScheme.surfaceContainerHigh
        },
        modifier = Modifier.clickable(onClick = onClick),
    ) {
        Text(
            label,
            style = MaterialTheme.typography.bodyMedium,
            color = if (selected) {
                MaterialTheme.colorScheme.background
            } else {
                MaterialTheme.colorScheme.onSurfaceVariant
            },
            modifier = Modifier.padding(horizontal = 18.dp, vertical = 12.dp),
        )
    }
}

private fun parseColor(value: String): Color = try {
    Color(AndroidColor.parseColor(value))
} catch (_: Exception) {
    Color(0xFF7A3E73)
}

@Composable
private fun BluetoothBlock(status: BluetoothStatus) {
    var showLog by remember { mutableStateOf(false) }
    DetailRow(
        "Bluetooth",
        when (status) {
            BluetoothStatus.DISABLED -> "Automatic connections off"
            BluetoothStatus.UNSUPPORTED -> "Unavailable on this phone"
            BluetoothStatus.NEEDS_PERMISSION -> "Choose Connect via Bluetooth in a chat to allow access"
            BluetoothStatus.ADAPTER_OFF -> "Turned off"
            BluetoothStatus.NOT_PAIRED -> "Add a friend first"
            BluetoothStatus.READY -> "Ready"
            BluetoothStatus.SEARCHING -> "Searching nearby…"
            BluetoothStatus.CONNECTED -> "Connected"
        },
    )
    TextButton(onClick = { showLog = !showLog }) {
        Text(if (showLog) "Hide Bluetooth diagnostics" else "Show Bluetooth diagnostics")
    }
    if (showLog) {
        val radioLog by androidx.compose.runtime.produceState(com.duochat.app.ble.BleLog.recent()) {
            while (true) {
                value = com.duochat.app.ble.BleLog.recent()
                kotlinx.coroutines.delay(2_000)
            }
        }
        androidx.compose.foundation.text.selection.SelectionContainer {
            Text(
                radioLog.joinToString("\n").ifEmpty { "No recent Bluetooth activity." },
                style = MaterialTheme.typography.bodySmall,
                fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

private data class ThemeOption(val id: String, val name: String, val colors: List<Color>)

private val themeOptions = listOf(
    ThemeOption(CLASSIC_PALETTE, "PrivCord", listOf(Color(0xFFF3F0E8), Color(0xFFFFE500), Color(0xFF0A0A0A))),
) + THEMES.map { theme ->
    ThemeOption(theme.id, theme.name, listOf(Color(theme.bg), Color(theme.surface), Color(theme.accent)))
}

@Composable
private fun ThemePicker(palette: String, onSelect: (String) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    val current = themeOptions.firstOrNull { it.id == palette } ?: themeOptions.first()
    val shape = RoundedCornerShape(12.dp)
    Box(Modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clip(shape)
                .border(1.dp, MaterialTheme.colorScheme.outlineVariant, shape)
                .clickable(role = Role.Button) { expanded = true }
                .heightIn(min = 48.dp)
                .padding(horizontal = 12.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f)) {
                Text("Color theme", style = MaterialTheme.typography.bodyMedium)
                Text("${themeOptions.size} choices", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            ThemeSwatch(current.colors)
            Text(
                current.name,
                modifier = Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Icon(Icons.Filled.ArrowDropDown, contentDescription = null, modifier = Modifier.size(20.dp))
        }
        if (expanded) {
            ThemeBrowser(current, onDismiss = { expanded = false }) { id ->
                expanded = false
                onSelect(id)
            }
        }
    }
}

@Composable
private fun ThemeBrowser(current: ThemeOption, onDismiss: () -> Unit, onSelect: (String) -> Unit) {
    val config = LocalConfiguration.current
    val columns = if (config.screenWidthDp >= 360 * config.fontScale) 2 else 1
    val rows = ((config.screenHeightDp - 220) / (88 * config.fontScale)).toInt().coerceIn(1, 4)
    // Keep the first two choices together even in a short landscape window.
    val count = (rows * columns).coerceAtLeast(2)
    val pages = themeOptions.chunked(count)
    var index by remember(count) { mutableStateOf(themeOptions.indexOf(current) / count) }
    val colors = MaterialTheme.colorScheme
    Dialog(onDismissRequest = onDismiss, properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(
            modifier = Modifier.padding(12.dp).widthIn(max = 560.dp).fillMaxWidth(),
            shape = RoundedCornerShape(26.dp),
            color = colors.surfaceContainer,
        ) {
            Column(Modifier.padding(14.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("Themes (${themeOptions.size})", Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
                    IconButton(onClick = onDismiss) { Icon(Icons.Filled.Close, "Close themes") }
                }
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween) {
                    IconButton(enabled = index > 0, onClick = { index-- }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, "Previous themes")
                    }
                    Text("Page ${index + 1} of ${pages.size}", Modifier.weight(1f), style = MaterialTheme.typography.labelLarge)
                    TextButton(enabled = index < pages.lastIndex, onClick = { index++ }) {
                        Text("Next")
                        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null)
                    }
                }
                androidx.compose.runtime.key(index) {
                    Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()).sectionEntrance(index),
                        verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        pages[index].chunked(columns).forEach { row ->
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                row.forEach { option ->
                                    val active = option.id == current.id
                                    val outline = if (active) accentInk() else colors.outlineVariant
                                    val tile = RoundedCornerShape(14.dp)
                                    Column(
                                        Modifier.weight(1f).clip(tile)
                                            .background(if (active) colors.primaryContainer else colors.surface)
                                            .border(if (active) 2.dp else 1.dp, outline, tile)
                                            .clickable(role = Role.Button) { onSelect(option.id) }
                                            .semantics { selected = active }
                                            .padding(12.dp),
                                    ) {
                                        Row(verticalAlignment = Alignment.CenterVertically) {
                                            ThemeSwatch(option.colors)
                                            Spacer(Modifier.weight(1f))
                                            if (active) Icon(Icons.Filled.Check, "Selected", Modifier.size(18.dp), tint = accentInk())
                                        }
                                        Spacer(Modifier.height(6.dp))
                                        Text(option.name, style = MaterialTheme.typography.labelLarge)
                                    }
                                }
                                if (row.size < columns) Spacer(Modifier.weight(1f))
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ThemeSwatch(colors: List<Color>) {
    val shape = RoundedCornerShape(5.dp)
    Row(
        Modifier.size(width = 30.dp, height = 16.dp)
            .clip(shape)
            .border(1.dp, MaterialTheme.colorScheme.outlineVariant, shape),
    ) {
        for (color in colors) {
            Box(Modifier.weight(1f).height(16.dp).background(color))
        }
    }
}

/** "Use my server": one address (and a token if asked); the relay and call servers come from the server itself. */
@Composable
private fun MyServerBlock(settings: AppSettings, onUpdateSettings: (AppSettings.() -> AppSettings) -> Unit) {
    var address by remember { mutableStateOf("") }
    var token by remember { mutableStateOf("") }
    var needsToken by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val canDiscover = settings.network.transportMode.allowsInternet && !settings.network.torMode
    val latestCanDiscover by androidx.compose.runtime.rememberUpdatedState(canDiscover)
    val scope = androidx.compose.runtime.rememberCoroutineScope()
    SectionTitle("Use my server")
    Text(
        "Type the address of a PrivCord server you or a friend runs. The relay and call servers come from it, so there is " +
            "nothing else to fill in. Your messages stay sealed: the server only carries them.",
        style = MaterialTheme.typography.bodySmall,
    )
    settings.servers.forEach { server ->
        val info = com.duochat.app.data.MyServerState.get(server.base)
        val status = when {
            info == null -> "Checking…"
            info.error != null -> info.error
            info.capabilitiesVerified -> {
                val roles = listOfNotNull("messages".takeIf { info.relay }, "calls".takeIf { info.turn != null })
                if (roles.isEmpty()) "Verified server. No messaging or call relay."
                else "Verified server. Available for ${roles.joinToString(" and ")}."
            }
            info.turn != null -> "Connected. Calls can use its relay."
            else -> "Connected. Messages only."
        }
        Spacer(Modifier.height(6.dp))
        DetailRow(server.name, status)
        info?.identity?.takeIf { it.state != com.duochat.app.data.ServerIdentity.State.CHANGED }?.let { id ->
            Text(
                when (id.state) {
                    com.duochat.app.data.ServerIdentity.State.UNVERIFIED -> "This server does not prove who it is (an older server)."
                    com.duochat.app.data.ServerIdentity.State.NEW -> "Identity ${id.fingerprint}: remembered now. Check it matches what its owner told you."
                    else -> "Identity ${id.fingerprint}: checked, same server as when you added it."
                },
                style = MaterialTheme.typography.bodySmall,
            )
        }
        TextButton(onClick = { onUpdateSettings { copy(servers = servers.filter { it.base != server.base }) } }) {
            Text("Remove ${server.name}")
        }
    }
    if (settings.servers.size < com.duochat.app.data.MyServer.MAX_SERVERS) {
        Spacer(Modifier.height(6.dp))
        DuoTextField(
            value = address,
            onValueChange = { address = it },
            label = { Text("Server address or bootstrap link") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )
        if (needsToken || token.isNotEmpty()) {
            Spacer(Modifier.height(6.dp))
            DuoSecretField(
                value = token,
                onValueChange = { token = it },
                label = { Text("Access token") },
                modifier = Modifier.fillMaxWidth(),
            )
        }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
        if (!canDiscover) {
            Text(
                "The current connection mode pauses server discovery.",
                style = MaterialTheme.typography.bodySmall,
            )
        }
        Button(
            enabled = !busy && address.isNotBlank() && canDiscover,
            onClick = {
                busy = true
                error = null
                val input = address
                val suppliedToken = token.trim()
                val origins = com.duochat.app.data.MyServer.candidates(input)
                val prior = settings.servers.firstOrNull { it.base in origins }
                scope.launch {
                    val result = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                        runCatching {
                            com.duochat.app.data.MyServer.discover(
                                input, suppliedToken, { url, supplied ->
                                    check(latestCanDiscover)
                                    com.duochat.app.data.MyServer.httpGet(url, supplied)
                                },
                                pinned = prior?.key.orEmpty(), capabilitiesRequired = prior?.capabilitiesRequired == true,
                                configuredBase = prior?.base,
                            )
                        }
                    }
                    busy = false
                    result.onSuccess { (saved, info) ->
                        onUpdateSettings {
                            val match = servers.firstOrNull { it.base == saved.base }
                            if ((match != null && match.key.isNotEmpty() && match.key != saved.key) ||
                                (match?.capabilitiesRequired == true && !saved.capabilitiesRequired)
                            ) {
                                error = "The saved server changed during this check. Try again."
                                this
                            } else {
                                com.duochat.app.data.MyServerState.set(saved.base, info)
                                copy(servers = (servers.filter { it.base != saved.base } + saved).takeLast(com.duochat.app.data.MyServer.MAX_SERVERS))
                            }
                        }
                        if (error == null) {
                            address = ""
                            token = ""
                            needsToken = false
                        }
                    }.onFailure {
                        val kind = (it as? com.duochat.app.data.MyServerException)?.kind
                        if (kind == com.duochat.app.data.MyServerException.Kind.NEEDS_TOKEN || kind == com.duochat.app.data.MyServerException.Kind.UNAUTHORIZED) needsToken = true
                        error = it.message ?: "Could not add that server."
                    }
                }
            },
        ) { Text(if (busy) "Looking\u2026" else "Add server") }
    }
}
