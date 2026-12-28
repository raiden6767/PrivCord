package com.duochat.app.ui

import android.graphics.BitmapFactory
import android.net.Uri
import android.provider.OpenableColumns
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.material.icons.automirrored.filled.Reply
import androidx.compose.material.icons.filled.AttachFile
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.automirrored.filled.InsertDriveFile
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.runtime.produceState
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import com.duochat.app.data.FileMeta
import androidx.compose.ui.graphics.asAndroidBitmap
import com.duochat.app.data.MAX_BIG_FILE_BYTES
import com.duochat.app.data.MAX_FILE_BYTES
import com.duochat.app.data.readCapped
import com.duochat.app.data.MessageType
import com.duochat.app.data.formatBytes
import com.duochat.app.data.isInlineImage
import com.duochat.app.data.isInlineVideo
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.animation.togetherWith
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.ui.focus.focusRequester
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.DoneAll
import androidx.compose.material.icons.filled.ErrorOutline
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Schedule
import androidx.compose.material.icons.filled.Shield
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.animation.core.animateFloat
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.withLink
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.duochat.app.data.MentionChoice
import com.duochat.app.data.displayMentions
import com.duochat.app.data.applyMention
import com.duochat.app.data.emojiOnlyCount
import com.duochat.app.data.encodeMentions
import com.duochat.app.data.findLinks
import com.duochat.app.data.mentionQuery
import com.duochat.app.data.mentionSuggestions
import com.duochat.app.data.mentionChoices
import com.duochat.app.data.ChatMessage
import com.duochat.app.data.ChatState
import com.duochat.app.data.ContactTrust
import com.duochat.app.data.ContactView
import com.duochat.app.data.DeliveryState
import com.duochat.app.data.EnginePhase
import com.duochat.app.data.GroupView
import com.duochat.app.data.LinkStatus
import com.duochat.app.data.MAX_TEXT_LENGTH
import com.duochat.app.data.countCodePoints
import java.text.SimpleDateFormat
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Date
import java.util.Locale

/**
 * One conversation: a friend or a group. The header shows the name, one status line and a single overflow menu.
 * Dangerous actions (erase everything) are not here; they live in Settings.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ChatScreen(
    state: ChatState,
    conversationId: String,
    muteUntil: Long,
    archived: Boolean,
    silent: Boolean = false,
    chatTool: (suspend (String, String, String) -> Result<String>)? = null,
    queueChatTool: ((String, String, String, (Result<String>) -> Unit) -> Unit)? = null,
    pendingDrafts: PendingDrafts? = null,
    onSetSilent: (Boolean) -> Unit = {},
    loadReceipts: suspend (String) -> String = { "[]" },
    onBack: () -> Unit,
    onSend: (String, String?, (Result<Unit>) -> Unit) -> Unit,
    onSendFile: (String, String, ByteArray, String?, (Result<Unit>) -> Unit) -> Unit,
    onSendBigFile: (String, String, java.io.File, String?, (Result<Unit>) -> Unit) -> Unit = { _, _, _, _, done -> done(Result.failure(IllegalStateException("Not available."))) },
    onSchedule: (String, Long, (Result<Unit>) -> Unit) -> Unit = { _, _, done -> done(Result.failure(IllegalStateException("Not available."))) },
    onCancelScheduled: (String, (Result<Unit>) -> Unit) -> Unit = { _, done -> done(Result.failure(IllegalStateException("Not available."))) },
    loadFile: suspend (String) -> Pair<FileMeta, ByteArray>?,
    onRetry: (String) -> Unit,
    onClearNotice: () -> Unit,
    onOpenDetails: () -> Unit,
    onVerify: () -> Unit,
    onMuteUntil: (Long) -> Unit,
    onSetArchived: (Boolean) -> Unit,
    quickTimes: ((List<Pair<String, Long>>) -> Unit) -> Unit = { it(emptyList()) },
    onClearChat: () -> Unit,
    onConnectBluetooth: () -> Unit,
    onLeaveChannel: () -> Unit,
    onMuteSender: (String) -> Unit,
    onDeleteMessage: (String, Boolean) -> Unit = { _, _ -> },
    onLoadEarlier: () -> Unit = {},
    onReact: (String, String) -> Unit = { _, _ -> },
    onEnableStoreForward: () -> Unit = {},
    onOpenConnectionSettings: () -> Unit = {},
    insight: suspend (String, String) -> String = { _, _ -> "[]" },
    attaching: AppViewModel.Attaching? = null,
    onSendPicked: (List<Uri>, String?, () -> Unit) -> Unit = { _, _, _ -> },
    onSendCapturedPhoto: (java.io.File, String?, () -> Unit) -> Unit = { _, _, _ -> },
    onCancelAttach: () -> Unit = {},
    onAttachErrorShown: (AppViewModel.Attaching) -> Unit = {},
    onRetryCapture: (AppViewModel.Attaching) -> Unit = {},
) {
    val friend: ContactView? = state.contacts.firstOrNull { it.uid == conversationId }
    val group: GroupView? = state.groups.firstOrNull { it.groupId == conversationId }
    val channel = state.channels.firstOrNull { it.id == conversationId }
    val isSelf = conversationId == state.uid
    val title = if (isSelf) "Saved messages" else friend?.name ?: group?.name ?: channel?.let { "# ${it.name}" } ?: "Chat"
    val messages = state.messages[conversationId].orEmpty()
    val context = LocalContext.current
    val canWrite = state.phase == EnginePhase.READY && (isSelf || friend != null || group?.iAmMember == true || channel != null)
    var menuOpen by remember { mutableStateOf(false) }
    var clearConfirm by remember { mutableStateOf(false) }
    var notificationsOpen by remember(conversationId) { mutableStateOf(false) }
    var mentionsOnly by remember(conversationId) { mutableStateOf(false) }
    LaunchedEffect(notificationsOpen, conversationId) {
        if (notificationsOpen && group != null) {
            mentionsOnly = chatTool?.invoke("mentions_only", conversationId, "")?.getOrNull() == "true"
        }
    }
    fun setMentionMode(enabled: Boolean) {
        if (group != null) queueChatTool?.invoke("set_mentions_only", conversationId, enabled.toString()) { result ->
            if (result.isSuccess) {
                mentionsOnly = enabled
                if (enabled) { onSetSilent(false); onMuteUntil(0L) }
            }
        }
    }
    var sealedOpen by remember { mutableStateOf(false) }
    var detailsId by remember(conversationId) { mutableStateOf<String?>(null) }
    val detailsFor = detailsId?.let { id -> messages.firstOrNull { it.messageId == id } }
    var replyingTo by remember(conversationId) { mutableStateOf<ChatMessage?>(null) }
    val directBlocked = friend != null && !friend.direct

    val status = when {
        isSelf -> "Only you · available on your linked devices"
        friend != null -> when (friend.link) {
            LinkStatus.CONNECTED -> friend.path?.let { "Connected · ${it.label}" } ?: "Connected"
            // How far it has got (the same words as the friend's details), not just "connecting".
            LinkStatus.CONNECTING -> friend.stage?.label ?: "Connecting…"
            LinkStatus.OFFLINE -> friend.stage?.label ?: "Waiting for ${friend.name}"
        }
        channel != null -> "Public channel · anyone who knows the name can read this"
        group != null -> group.exitNote ?: "${group.members.size} members · ${group.connectedCount} connected"
        else -> ""
    }

    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        topBar = {
            TopAppBar(
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.background),
                navigationIcon = {
                    IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back") }
                },
                title = {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.clickable(onClick = onOpenDetails),
                    ) {
                        val live = friend?.link == LinkStatus.CONNECTED || (group?.connectedCount ?: 0) > 0 || channel?.connected == true
                        // The online dot sits on the avatar, so the status line starts exactly under the name.
                        InitialsAvatar(title.removePrefix("# "), 40, online = live, group = group != null || channel != null)
                        Spacer(Modifier.width(12.dp))
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.Center) {
                            // The name comes first: when the screen or the font leaves no room for both, the badge is left out
                            // (one line only: the bar has a fixed height) instead of squeezing the name down to one letter.
                            @OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
                            androidx.compose.foundation.layout.FlowRow(
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                itemVerticalAlignment = Alignment.CenterVertically,
                                maxLines = 1,
                            ) {
                                Text(title, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                SealedChip(onClick = { sealedOpen = true })
                            }
                            Text(
                                status,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                },
                actions = {
                    Box {
                        IconButton(onClick = { menuOpen = true }) { Icon(Icons.Filled.MoreVert, contentDescription = "More") }
                        DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                            if (!isSelf) DropdownMenuItem(
                                text = { Text(if (channel != null) "Leave channel" else if (group != null) "Group details" else "Friend details") },
                                onClick = { menuOpen = false; if (channel != null) onLeaveChannel() else onOpenDetails() },
                            )
                            if (friend != null && !friend.checked) {
                                DropdownMenuItem(text = { Text("Check it's really them") }, onClick = { menuOpen = false; onVerify() })
                            }
                            DropdownMenuItem(
                                text = { Text(if (archived) "Bring back to chats" else "Archive chat") },
                                onClick = { menuOpen = false; onSetArchived(!archived) },
                            )
                            if (!isSelf) DropdownMenuItem(
                                text = { Text("Notifications") },
                                onClick = { menuOpen = false; notificationsOpen = true },
                            )
                            if (friend != null && friend.link != LinkStatus.CONNECTED) {
                                DropdownMenuItem(
                                    text = { Text("Connect via Bluetooth") },
                                    onClick = { menuOpen = false; onConnectBluetooth() },
                                )
                            }
                            DropdownMenuItem(text = { Text("Clear this chat") }, onClick = { menuOpen = false; clearConfirm = true })
                        }
                    }
                },
            )
        },
        bottomBar = {
            if (canWrite && directBlocked) {
                Surface(color = MaterialTheme.colorScheme.background, modifier = Modifier.fillMaxWidth().navigationBarsPadding()) {
                    Text(
                        if (state.groupOnly) {
                            "You stay group-only with people you meet in groups. To message ${friend?.name} directly, swap invites (Add friend)."
                        } else {
                            "${friend?.name} stays group-only. You can talk in your groups; to message directly, swap invites (Add friend)."
                        },
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        textAlign = TextAlign.Center,
                        modifier = Modifier.fillMaxWidth().padding(16.dp),
                    )
                }
            } else if (canWrite) {
                Composer(
                    connected = isSelf || friend?.link == LinkStatus.CONNECTED || (group?.connectedCount ?: 0) > 0 || channel?.connected == true,
                    isChannel = channel != null,
                    draftId = conversationId,
                    draftAccount = state.uid,
                    pendingDrafts = pendingDrafts,
                    draftRevision = state.draftRevision,
                    draftTool = chatTool,
                    draftSave = queueChatTool,
                    mentions = mentionChoices(group?.members.orEmpty().filter { it.uid != state.uid }),
                    modifier = Modifier.windowInsetsPadding(WindowInsets.navigationBars.union(WindowInsets.ime)),
                    replyingTo = replyingTo,
                    replyName = replyingTo?.let { r -> if (r.senderId == state.uid) "yourself" else (group?.members?.firstOrNull { it.uid == r.senderId }?.name ?: friend?.name ?: "them") },
                    onCancelReply = { replyingTo = null },
                    scheduled = state.scheduled.filter { it.target == conversationId },
                    onSchedule = onSchedule,
                    quickTimes = quickTimes,
                    onCancelScheduled = onCancelScheduled,
                    onSend = { text, done ->
                        val submittedReply = replyingTo?.messageId
                        onSend(text, submittedReply) { r ->
                            if (r.isSuccess && replyingTo?.messageId == submittedReply) replyingTo = null
                            done(r)
                        }
                    },
                    onSendFile = { name, mime, bytes, done ->
                        val submittedReply = replyingTo?.messageId
                        onSendFile(name, mime, bytes, submittedReply) { r ->
                            if (r.isSuccess && replyingTo?.messageId == submittedReply) replyingTo = null
                            done(r)
                        }
                    },
                    onSendBigFile = { name, mime, file, done ->
                        val submittedReply = replyingTo?.messageId
                        onSendBigFile(name, mime, file, submittedReply) { r ->
                            if (r.isSuccess && replyingTo?.messageId == submittedReply) replyingTo = null
                            done(r)
                        }
                    },
                    attaching = attaching?.takeIf { it.chatId == conversationId },
                    onSendPicked = { uris ->
                        val submittedReply = replyingTo?.messageId
                        onSendPicked(uris, submittedReply) { if (replyingTo?.messageId == submittedReply) replyingTo = null }
                    },
                    onSendCapturedPhoto = { file ->
                        val submittedReply = replyingTo?.messageId
                        onSendCapturedPhoto(file, submittedReply) { if (replyingTo?.messageId == submittedReply) replyingTo = null }
                    },
                    onCancelAttach = onCancelAttach,
                    onAttachErrorShown = onAttachErrorShown,
                    onRetryCapture = onRetryCapture,
                )
            } else if (group != null) {
                Surface(color = MaterialTheme.colorScheme.background, modifier = Modifier.fillMaxWidth().navigationBarsPadding()) {
                    Text(
                        (group.exitNote ?: "You cannot write here") + ". You can still read this chat.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        textAlign = TextAlign.Center,
                        modifier = Modifier.fillMaxWidth().padding(16.dp),
                    )
                }
            }
        },
    ) { padding ->
        if (notificationsOpen) {
            val now = System.currentTimeMillis()
            val tomorrow = java.util.Calendar.getInstance().apply {
                add(java.util.Calendar.DAY_OF_YEAR, 1)
                set(java.util.Calendar.HOUR_OF_DAY, 8)
                set(java.util.Calendar.MINUTE, 0)
                set(java.util.Calendar.SECOND, 0)
                set(java.util.Calendar.MILLISECOND, 0)
            }.timeInMillis
            androidx.compose.material3.AlertDialog(
                onDismissRequest = { notificationsOpen = false },
                title = { Text("Chat notifications") },
                text = {
                    Column {
                        Text(if (muteUntil > now) "Muted" else if (mentionsOnly) "Mentions only" else if (silent) "Silent" else "On")
                        TextButton(onClick = { setMentionMode(false); onSetSilent(false); onMuteUntil(0L) }) { Text("On") }
                        TextButton(onClick = { setMentionMode(false); onSetSilent(true); onMuteUntil(0L) }) { Text("Silent") }
                        if (group != null && queueChatTool != null) TextButton(onClick = { setMentionMode(true) }) { Text("Mentions only") }
                        listOf(
                            "Mute for 1 hour" to now + 3_600_000L,
                            "Mute for 8 hours" to now + 8 * 3_600_000L,
                            "Mute until tomorrow" to tomorrow,
                            "Mute until I turn it on" to com.duochat.app.data.MUTE_FOREVER,
                        ).forEach { (label, until) ->
                            TextButton(onClick = { onMuteUntil(until); notificationsOpen = false }) { Text(label) }
                        }
                    }
                },
                confirmButton = { TextButton(onClick = { notificationsOpen = false }) { Text("Close") } },
            )
        }
        Column(Modifier.fillMaxSize().padding(padding)) {
            state.error?.let { Banner(Icons.Filled.ErrorOutline, it, MaterialTheme.colorScheme.errorContainer, MaterialTheme.colorScheme.onErrorContainer, onDismiss = onClearNotice) }
            state.notice?.let {
                Banner(Icons.Filled.Shield, it, MaterialTheme.colorScheme.primaryContainer, MaterialTheme.colorScheme.onPrimaryContainer, onDismiss = onClearNotice)
            }
            if (friend != null && friend.link == LinkStatus.CONNECTED && friend.path == com.duochat.app.data.ConnectionPath.BLUETOOTH) {
                Banner(
                    Icons.Filled.Shield,
                    "Nearby mode: no internet needed. This chat is going over Bluetooth ${com.duochat.app.data.hopsWords(state.meshHops[conversationId])} to ${friend.name}'s phone.",
                    MaterialTheme.colorScheme.surfaceVariant, MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            detailsFor?.let { m ->
                androidx.compose.material3.AlertDialog(
                    onDismissRequest = { detailsId = null },
                    title = { Text("Delivery details") },
                    text = {
                        Column {
                            Text("Created " + java.text.DateFormat.getDateTimeInstance().format(java.util.Date(m.clientCreatedAt)), style = MaterialTheme.typography.bodySmall)
                            Spacer(Modifier.height(8.dp))
                            Text(com.duochat.app.data.deliveryWords(m.deliveryState), style = MaterialTheme.typography.titleMedium)
                            if (m.deliveryState == DeliveryState.SENT) {
                                Text(
                                    "Sent means this device handed the message to a link or relay. Delivery confirmation is separate and may still be waiting.",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                            if (m.deliveryState == DeliveryState.QUEUED && friend != null &&
                                friend.link != LinkStatus.CONNECTED &&
                                state.signaling != com.duochat.app.signaling.SignalingStatus.ONLINE
                            ) {
                                Text(
                                    "This chat has no direct connection and the connection service isn’t ready. PrivCord will retry.",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                            if (m.totalRecipients > 1) Text("Delivered to ${m.deliveredTo} of ${m.totalRecipients} people", style = MaterialTheme.typography.bodyMedium)
                            if (friend != null) {
                                Text(
                                    "Delivered or read means at least one of ${friend.name}'s devices acknowledged this message. It does not tell us whether the device they are using right now has it. The device list shows which known devices have it; waiting means no acknowledgment from that device yet.",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                            friend?.path?.let { Text("Right now this chat is ${it.label.lowercase()}.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                            val receipts by produceState(emptyList<com.duochat.app.data.Receipt>(), m.messageId, m.deliveryState) {
                                value = withContext(Dispatchers.IO) { com.duochat.app.data.parseReceipts(loadReceipts(m.messageId)) }
                            }
                            if (receipts.isNotEmpty()) {
                                Spacer(Modifier.height(8.dp))
                                val timeFormat = java.text.DateFormat.getTimeInstance(java.text.DateFormat.SHORT)
                                receipts.forEach { r ->
                                    Text(
                                        com.duochat.app.data.receiptLine(r) { at -> timeFormat.format(java.util.Date(at)) },
                                        style = MaterialTheme.typography.bodyMedium,
                                    )
                                }
                            }
                            Spacer(Modifier.height(8.dp))
                            if (friend == null) Text(
                                "Messages are end-to-end encrypted on every route. A person with several devices gets the message on each; the first one to receive it counts.",
                                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    },
                    confirmButton = { TextButton(onClick = { detailsId = null }) { Text("Close") } },
                )
            }
            if (channel != null) {
                Banner(
                    Icons.Filled.Shield,
                    "Public channel: anyone who knows the name can read it. Your messages show your name and a short ID.",
                    MaterialTheme.colorScheme.surfaceVariant, MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            friend?.diagnosis?.let { d ->
                Surface(
                    color = MaterialTheme.colorScheme.tertiaryContainer, shape = MaterialTheme.shapes.medium,
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
                ) {
                    Column(Modifier.padding(start = 16.dp, end = 8.dp, top = 12.dp, bottom = 4.dp)) {
                        Text(d.message, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onTertiaryContainer)
                        Row {
                            if (com.duochat.app.data.DiagnosisAction.ENABLE_STORE_FORWARD in d.actions) {
                                TextButton(onClick = onEnableStoreForward) { Text("Deliver via relays") }
                            }
                            if (d.actions.any { it == com.duochat.app.data.DiagnosisAction.ADD_TURN || it == com.duochat.app.data.DiagnosisAction.OPEN_CONNECTION_SETTINGS }) {
                                TextButton(onClick = onOpenConnectionSettings) { Text("Connection settings") }
                            }
                        }
                    }
                }
            }
            if (friend != null && friend.trust == ContactTrust.INTRODUCED && !friend.checked && friend.direct) {
                Banner(
                    Icons.Filled.Shield,
                    "Introduced by ${friend.introducedByName ?: "a group member"}. You can check it's really ${friend.name}.",
                    MaterialTheme.colorScheme.surfaceVariant, MaterialTheme.colorScheme.onSurfaceVariant,
                    actionLabel = "Verify", onAction = onVerify,
                )
            }
            if (state.pagedHistory && state.displayedHistory != conversationId) {
                Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                    androidx.compose.material3.CircularProgressIndicator(Modifier.size(24.dp))
                }
            } else MessageList(
                messages = messages,
                convId = conversationId,
                selfUid = state.uid,
                isGroup = group != null || channel != null,
                canReply = channel == null,
                onMute = if (channel != null) onMuteSender else null,
                nameOf = { uid -> group?.members?.firstOrNull { it.uid == uid }?.name ?: friend?.name ?: "Member" },
                onRetry = onRetry,
                onReply = { replyingTo = it },
                onDelete = onDeleteMessage,
                onCancelQueued = if (queueChatTool != null && !isSelf && channel == null) { id, file ->
                    queueChatTool(if (file) "stop_file_send" else "cancel_queued_send", id, "") { result ->
                        val message = when {
                            result.isFailure -> "Could not cancel the send. Try again."
                            result.getOrNull() != "true" -> "That send can no longer be cancelled."
                            else -> null
                        }
                        if (message != null) Toast.makeText(context, message, Toast.LENGTH_SHORT).show()
                    }
                } else null,
                earlier = state.earlier[conversationId] ?: 0,
                onLoadEarlier = onLoadEarlier,
                onDetails = { detailsId = it.messageId },
                onReact = onReact,
                loadFile = loadFile,
                transfers = state.transfers,
                modifier = Modifier.weight(1f),
            )
        }
    }

    if (clearConfirm) {
        AlertDialog(
            onDismissRequest = { clearConfirm = false },
            title = { Text("Clear this chat?") },
            text = { Text(if (isSelf) "Clear the saved messages on this device?" else "The messages are deleted from this phone only. $title keeps their copy.") },
            confirmButton = { TextButton(onClick = { clearConfirm = false; onClearChat() }) { Text("Clear") } },
            dismissButton = { TextButton(onClick = { clearConfirm = false }) { Text("Cancel") } },
        )
    }
    if (sealedOpen) {
        val kind = if (channel != null) "channel" else if (group != null) "group" else "direct"
        val note by produceState<com.duochat.app.data.SecurityNote?>(null, kind) {
            value = com.duochat.app.data.parseSecurityNote(insight("chat_security", com.duochat.app.data.jsonString(kind)))
        }
        AlertDialog(
            onDismissRequest = { sealedOpen = false },
            icon = { Icon(Icons.Filled.Lock, contentDescription = null) },
            title = { Text(note?.headline ?: "Sealed chat") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    note?.lines?.forEach { Text(it, style = MaterialTheme.typography.bodyMedium) }
                }
            },
            confirmButton = { TextButton(onClick = { sealedOpen = false }) { Text("OK") } },
        )
    }
}

@Composable
private fun Banner(
    icon: ImageVector,
    text: String,
    container: Color,
    content: Color,
    onDismiss: (() -> Unit)? = null,
    actionLabel: String? = null,
    onAction: (() -> Unit)? = null,
) {
    Surface(
        color = container, shape = MaterialTheme.shapes.medium,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
    ) {
        Row(
            modifier = Modifier.heightIn(min = 48.dp).padding(start = 14.dp, end = 4.dp, top = 6.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(icon, contentDescription = null, tint = content, modifier = Modifier.size(18.dp))
            Spacer(Modifier.width(10.dp))
            Text(text, style = MaterialTheme.typography.bodySmall, color = content, modifier = Modifier.weight(1f))
            if (actionLabel != null && onAction != null) TextButton(onClick = onAction) { Text(actionLabel, color = content) }
            if (onDismiss != null) {
                IconButton(onClick = onDismiss) {
                    Icon(Icons.Filled.Close, contentDescription = "Dismiss", tint = content, modifier = Modifier.size(18.dp))
                }
            }
        }
    }
}

@Composable
private fun MessageList(
    messages: List<ChatMessage>,
    selfUid: String,
    isGroup: Boolean,
    nameOf: (String) -> String,
    onRetry: (String) -> Unit,
    onReply: (ChatMessage) -> Unit,
    onDelete: (String, Boolean) -> Unit,
    onCancelQueued: ((String, Boolean) -> Unit)?,
    onDetails: (ChatMessage) -> Unit = {},
    onReact: (String, String) -> Unit,
    loadFile: suspend (String) -> Pair<FileMeta, ByteArray>?,
    transfers: Map<String, Float>,
    earlier: Int = 0,
    onLoadEarlier: () -> Unit = {},
    convId: String = "",
    canReply: Boolean = true,
    onMute: ((String) -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    // The list is laid out from the bottom (newest message = item 0). Anchored at the bottom like this, it stays put when the
    // keyboard opens or the composer grows, and when photos below finish loading; a top-anchored list kept its top instead and
    // slid the newest messages under the composer, which looked like the chat jumping up.
    val listState = androidx.compose.runtime.saveable.rememberSaveable(convId, saver = androidx.compose.foundation.lazy.LazyListState.Saver) {
        androidx.compose.foundation.lazy.LazyListState()
    }
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val newest = remember(messages) { messages.asReversed() }
    // Messages already here when the chat opened are drawn as they are; only ones that arrive while you watch animate in.
    val initialIds = remember(convId) { messages.mapTo(HashSet()) { it.messageId } }
    // True while the view follows the newest message. Dragging away turns it off; coming back to the bottom turns it on.
    var pinned by remember(convId) { mutableStateOf(listState.firstVisibleItemIndex == 0 && listState.firstVisibleItemScrollOffset == 0) }
    var unseen by remember(convId) { mutableStateOf(0) }
    var previousIds by remember(convId) { mutableStateOf<List<String>?>(null) }
    val atBottom by remember(listState) {
        androidx.compose.runtime.derivedStateOf {
            listState.firstVisibleItemIndex == 0 && listState.firstVisibleItemScrollOffset < 48
        }
    }
    LaunchedEffect(listState) {
        androidx.compose.runtime.snapshotFlow { listState.isScrollInProgress to atBottom }.collect { (dragging, bottom) ->
            if (dragging) pinned = bottom
            if (bottom) unseen = 0
        }
    }
    LaunchedEffect(convId, earlier, newest.size) {
        if (earlier <= 0 || newest.isEmpty()) return@LaunchedEffect
        var requested = false
        androidx.compose.runtime.snapshotFlow {
            listState.isScrollInProgress && listState.layoutInfo.visibleItemsInfo.any { it.index >= newest.size - 6 }
        }.collect { nearEarlier ->
            if (nearEarlier && !requested) {
                requested = true
                onLoadEarlier()
            }
        }
    }
    // A new message at the bottom: follow it while pinned or when we sent it, otherwise count it on the "new messages" button.
    LaunchedEffect(convId, messages) {
        val current = messages.map { it.messageId }
        val before = previousIds
        previousIds = current
        if (before.isNullOrEmpty() || current.isEmpty()) return@LaunchedEffect
        val added = messages.drop(arrivalSuffixStart(before, current))
        if (added.isEmpty()) return@LaunchedEffect
        if (pinned || added.last().senderId == selfUid) {
            pinned = true
            listState.animateScrollToItem(0)
        } else {
            unseen += added.count { it.senderId != selfUid }
        }
    }

    if (messages.isEmpty()) {
        Box(modifier = modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Surface(shape = CircleShape, color = MaterialTheme.colorScheme.surfaceContainerHigh) {
                    Icon(
                        Icons.Filled.Lock, contentDescription = null, tint = MaterialTheme.colorScheme.onSurface,
                        modifier = Modifier.padding(20.dp).size(28.dp),
                    )
                }
                Spacer(Modifier.height(18.dp))
                Text("No messages yet", style = MaterialTheme.typography.titleLarge)
                Spacer(Modifier.height(8.dp))
                Text(
                    "Send a message to start the conversation.",
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.widthIn(max = 300.dp),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                )
            }
        }
        return
    }

    Box(modifier = modifier.fillMaxWidth()) {
        LazyColumn(
            state = listState,
            reverseLayout = true,
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(3.dp, Alignment.Bottom),
        ) {
            itemsIndexed(newest, key = { _, message -> message.messageId }) { index, message ->
                // `newest` runs newest first, so the message before this one in time is the next item.
                val day = formatDay(message.clientCreatedAt)
                val previous = newest.getOrNull(index + 1)
                val showDay = previous == null || formatDay(previous.clientCreatedAt) != day
                val grouped = previous != null && !showDay && previous.senderId == message.senderId &&
                    message.clientCreatedAt - previous.clientCreatedAt < 4 * 60_000
                val next = newest.getOrNull(index - 1)
                val lastOfRun = next == null || next.senderId != message.senderId ||
                    formatDay(next.clientCreatedAt) != day || next.clientCreatedAt - message.clientCreatedAt >= 4 * 60_000
                Column(
                    Modifier
                        // The rest of the chat makes room smoothly; a deleted or expired message fades away.
                        .animateItem(
                            fadeInSpec = null,
                            placementSpec = androidx.compose.animation.core.spring(
                                stiffness = androidx.compose.animation.core.Spring.StiffnessMediumLow,
                                visibilityThreshold = androidx.compose.ui.unit.IntOffset.VisibilityThreshold,
                            ),
                            fadeOutSpec = androidx.compose.animation.core.tween(Motion.SMALL_OUT),
                        )
                        .arrive(play = index < 3 && message.messageId !in initialIds, fromStart = message.senderId != selfUid)
                        .padding(top = if (grouped || showDay) 0.dp else 6.dp),
                ) {
                    if (showDay) DaySeparator(day)
                    val own = message.senderId == selfUid
                    MessageBubble(
                        message = message,
                        own = own,
                        senderName = if (own) "You" else (message.senderName ?: nameOf(message.senderId)),
                        canReply = canReply,
                        onMute = onMute,
                        showName = isGroup && !own && !grouped,
                        showAvatar = lastOfRun,
                        grouped = grouped,
                        lastOfRun = lastOfRun,
                        isGroup = isGroup,
                        onRetry = onRetry,
                        onReply = onReply,
                        onDelete = onDelete,
                        onCancelQueued = onCancelQueued,
                        onDetails = onDetails,
                        onReact = onReact,
                        selfUid = selfUid,
                        loadFile = loadFile,
                        progress = transfers[message.messageId],
                        quotedName = message.replyTo?.let { r -> if (r.author == selfUid) "You" else nameOf(r.author) },
                        onJumpTo = { id ->
                            val at = newest.indexOfFirst { it.messageId == id }
                            if (at >= 0) {
                                pinned = false
                                scope.launch { listState.animateScrollToItem(at) }
                            } else {
                                android.widget.Toast.makeText(context, "Original message is not loaded or was deleted. Load earlier messages to check.", android.widget.Toast.LENGTH_SHORT).show()
                            }
                        },
                    )
                }
            }
            // The list runs from the bottom, so the last item is the top of the chat.
            if (earlier > 0) {
                item(key = "load-earlier") {
                    androidx.compose.material3.TextButton(
                        onClick = onLoadEarlier,
                        modifier = Modifier.fillMaxWidth(),
                    ) { Text("Load earlier messages ($earlier)") }
                }
            }
        }
        androidx.compose.animation.AnimatedVisibility(
            visible = !atBottom,
            enter = androidx.compose.animation.fadeIn() + androidx.compose.animation.scaleIn(initialScale = 0.8f),
            exit = androidx.compose.animation.fadeOut() + androidx.compose.animation.scaleOut(targetScale = 0.8f),
            modifier = Modifier.align(Alignment.BottomEnd).padding(end = 14.dp, bottom = 14.dp),
        ) {
            // Back to the newest message; shows how many arrived while reading further up.
            androidx.compose.material3.SmallFloatingActionButton(
                onClick = {
                    pinned = true
                    unseen = 0
                    scope.launch { listState.animateScrollToItem(0) }
                },
                containerColor = MaterialTheme.colorScheme.surfaceVariant,
                contentColor = MaterialTheme.colorScheme.onSurfaceVariant,
            ) {
                androidx.compose.material3.BadgedBox(
                    badge = { if (unseen > 0) androidx.compose.material3.Badge { Text(if (unseen > 99) "99+" else "$unseen") } },
                ) {
                    Icon(Icons.Filled.KeyboardArrowDown, contentDescription = if (unseen > 0) "$unseen new messages" else "Go to the newest message")
                }
            }
        }
    }
}

@Composable
private fun DaySeparator(label: String) {
    Text(
        label,
        style = MaterialTheme.typography.labelMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        textAlign = TextAlign.Center,
        modifier = Modifier.fillMaxWidth().padding(top = 20.dp, bottom = 10.dp),
    )
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun MessageBubble(
    message: ChatMessage,
    own: Boolean,
    senderName: String,
    showName: Boolean,
    showAvatar: Boolean,
    grouped: Boolean,
    lastOfRun: Boolean,
    isGroup: Boolean,
    onRetry: (String) -> Unit,
    onReply: (ChatMessage) -> Unit,
    onDelete: (String, Boolean) -> Unit,
    onCancelQueued: ((String, Boolean) -> Unit)?,
    onDetails: (ChatMessage) -> Unit = {},
    onReact: (String, String) -> Unit,
    selfUid: String,
    loadFile: suspend (String) -> Pair<FileMeta, ByteArray>?,
    progress: Float?,
    quotedName: String?,
    onJumpTo: (String) -> Unit,
    canReply: Boolean = true,
    onMute: ((String) -> Unit)? = null,
) {
    val showDelivery = message.conversationId != selfUid
    val context = LocalContext.current
    var menuOpen by remember { mutableStateOf(false) }
    // Delete for everyone removes the message from their phones too and can't be undone: ask once before it goes.
    var confirmEveryone by remember { mutableStateOf(false) }
    if (confirmEveryone) {
        AlertDialog(
            onDismissRequest = { confirmEveryone = false },
            title = { Text("Delete for everyone?") },
            text = { Text("This removes the message from everyone's chat. It can't be undone.") },
            confirmButton = {
                TextButton(onClick = { confirmEveryone = false; onDelete(message.messageId, true) }) { Text("Delete") }
            },
            dismissButton = { TextButton(onClick = { confirmEveryone = false }) { Text("Cancel") } },
        )
    }

    val haptics = androidx.compose.ui.platform.LocalHapticFeedback.current
    val scope = rememberCoroutineScope()
    // Android 9 and older: the system "save as" screen (writing to shared folders there needs a storage permission).
    // The file is written by the engine to a copy in the cache folder a piece at a time, then copied to where it is saved:
    // a big file is never held in memory. (Without the engine's help it is loaded whole, as before.)
    val saveFile = LocalSaveFile.current
    // The copy's path is kept across a rebuilt screen (turning the phone, or the app restarted while the picker was open).
    var pendingSave by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf<String?>(null) }
    var saving by remember { mutableStateOf(false) }
    val saveAs = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri: Uri? ->
        val copy = pendingSave?.let { java.io.File(it) }?.takeIf { it.exists() }
        pendingSave = null
        if (uri != null && copy == null) {
            // Nothing to write any more: remove the empty file the picker made.
            runCatching { android.provider.DocumentsContract.deleteDocument(context.contentResolver, uri) }
            Toast.makeText(context, "Not saved, try again", Toast.LENGTH_SHORT).show()
        } else if (copy != null) {
            saving = true
            scope.launch {
                try {
                    val ok = uri != null && withContext(Dispatchers.IO) {
                        runCatching {
                            // CreateDocument gave us a new destination. If copying fails, do not leave a partial document.
                            AttachmentSave.complete(
                                {
                                    context.contentResolver.openOutputStream(uri)?.use { out ->
                                        copy.inputStream().use { it.copyTo(out, 1 shl 20) }
                                    } ?: error("no stream")
                                },
                                { true },
                                { android.provider.DocumentsContract.deleteDocument(context.contentResolver, uri) },
                            )
                        }.isSuccess
                    }
                    if (uri != null) Toast.makeText(context, if (ok) "Saved" else "Could not save the file", Toast.LENGTH_SHORT).show()
                } finally {
                    withContext(NonCancellable + Dispatchers.IO) { runCatching { copy.delete() } }
                    saving = false
                }
            }
        }
    }
    val save: () -> Unit = saveAction@{
        // A second tap must not replace the path belonging to an already open Save As picker.
        if (saving || pendingSave != null) return@saveAction
        saving = true
        scope.launch {
            val dir = java.io.File(context.cacheDir, "saving")
            val copy = java.io.File(dir, java.util.UUID.randomUUID().toString())
            var handedToPicker = false
            try {
                val meta = withContext(Dispatchers.IO) {
                    check(dir.isDirectory || dir.mkdirs() || dir.isDirectory) { "Could not create the save folder" }
                    if (saveFile != null) {
                        saveFile(message.messageId, copy)
                    } else {
                        loadFile(message.messageId)?.let { (m, bytes) -> copy.writeBytes(bytes); m }
                    }
                }
                if (meta == null || !copy.exists()) {
                    Toast.makeText(context, "No longer stored on this phone", Toast.LENGTH_SHORT).show()
                    return@launch
                }
                when (val result = saveToDevice(context, meta.name, meta.mime, copy)) {
                    null -> {
                        pendingSave = copy.absolutePath
                        try {
                            saveAs.launch(meta.name)
                            handedToPicker = true
                        } catch (e: Exception) {
                            pendingSave = null
                            throw e
                        }
                    }
                    else -> Toast.makeText(
                        context,
                        result.fold({ "Saved to $it" }, { "Could not save the file" }),
                        Toast.LENGTH_SHORT,
                    ).show()
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                Toast.makeText(context, "Could not save the file", Toast.LENGTH_SHORT).show()
            } finally {
                if (!handedToPicker) withContext(NonCancellable + Dispatchers.IO) { runCatching { copy.delete() } }
                saving = false
            }
        }
    }
    val openMenu = {
        haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.LongPress)
        menuOpen = true
    }
    // Corners: round on the outside; tighter where a bubble touches another one from the same person; a small tail on the
    // last bubble of a run, on the sender's side.
    val big = 20.dp
    val joined = 6.dp
    val tail = 6.dp
    val shape = if (own) {
        RoundedCornerShape(topStart = big, bottomStart = big, topEnd = if (grouped) joined else big, bottomEnd = if (lastOfRun) tail else joined)
    } else {
        RoundedCornerShape(topEnd = big, bottomEnd = big, topStart = if (grouped) joined else big, bottomStart = if (lastOfRun) tail else joined)
    }

    SwipeToReply(enabled = canReply && !message.deleted, onReply = { onReply(message) }) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = if (own) Arrangement.End else Arrangement.Start,
        verticalAlignment = Alignment.Bottom,
    ) {
        if (!own && isGroup) {
            // Group chats: the sender's avatar next to the last bubble of their run, a gap of the same width elsewhere.
            Box(Modifier.width(32.dp)) { if (showAvatar) InitialsAvatar(senderName, 26) }
        }
        // At most about four fifths of the row, on any screen width; the rest stays open on the other side.
        Box(Modifier.weight(1f, fill = false).padding(start = if (own) 48.dp else 0.dp, end = if (own) 0.dp else 48.dp)) {
            // Incoming bubbles must stand out from the background: on a light theme the background is grey, so they are white.
            val incoming = MaterialTheme.colorScheme.surfaceContainerHigh
            val failed = message.deliveryState.offersManualRetry
            // A message of one to three emoji and nothing else is drawn large with no bubble; only its time stays in a small pill.
            val emojis = if (message.type == MessageType.TEXT && !message.deleted && !failed && message.replyTo == null && !message.mentionsMe) emojiOnlyCount(message.text) else 0
            // A message that failed is not "yours yet": it drops the plum for the error tone, with words saying so.
            val fill = when {
                own && failed -> MaterialTheme.colorScheme.errorContainer
                own -> LocalOwnFill.current
                else -> incoming
            }
            Surface(
                color = if (emojis > 0) Color.Transparent else fill,
                shape = shape,
                modifier = Modifier.combinedClickable(onClick = {}, onLongClick = openMenu),
            ) {
                Column(Modifier.padding(start = 14.dp, end = 14.dp, top = 9.dp, bottom = 7.dp)) {
                    if (showName) {
                        Text(
                            senderName, style = MaterialTheme.typography.labelMedium,
                            color = if (MaterialTheme.colorScheme.background.luminance() < 0.5f) Color.hsl(avatarHue(senderName).toFloat(), 0.70f, 0.74f)
                            else Color.hsl(avatarHue(senderName).toFloat(), 0.60f, 0.36f),
                            modifier = Modifier.padding(bottom = 2.dp),
                        )
                    }
                    val bodyColor = when {
                        own && failed -> MaterialTheme.colorScheme.onErrorContainer
                        // No bubble behind it: the emoji and its reactions sit on the chat background.
                        emojis > 0 -> MaterialTheme.colorScheme.onSurface
                        own -> LocalOnOwnFill.current
                        else -> MaterialTheme.colorScheme.onSurface
                    }
                    message.replyTo?.let { reply ->
                        Row(
                            modifier = Modifier.padding(bottom = 6.dp).height(IntrinsicSize.Min)
                                .clip(RoundedCornerShape(6.dp)).background(bodyColor.copy(alpha = 0.12f))
                                .clickable { onJumpTo(reply.id) },
                        ) {
                            Box(Modifier.width(3.dp).fillMaxHeight().background(bodyColor.copy(alpha = 0.8f)))
                            Column(Modifier.padding(horizontal = 8.dp, vertical = 4.dp)) {
                                Text(quotedName ?: "Earlier message", style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.SemiBold, color = bodyColor)
                                Text(reply.preview, style = MaterialTheme.typography.bodySmall, color = bodyColor.copy(alpha = 0.85f), maxLines = 2, overflow = TextOverflow.Ellipsis)
                            }
                        }
                    }
                    if (message.deleted) {
                        Text("This message was deleted", style = MaterialTheme.typography.bodyMedium, fontStyle = androidx.compose.ui.text.font.FontStyle.Italic, color = bodyColor.copy(alpha = 0.7f))
                    } else if (message.type == MessageType.FILE && message.file != null) {
                        FileContent(message, bodyColor, loadFile, progress, own = own, onSave = save, onLongPress = openMenu)
                    } else {
                        if (message.mentionsMe) Text("Mentioned you", style = MaterialTheme.typography.labelMedium, color = bodyColor)
                        var pendingLink by remember { mutableStateOf<String?>(null) }
                        val body = remember(message.text, bodyColor) { linkedText(message.text, bodyColor) { pendingLink = it } }
                        if (emojis > 0) {
                            val size = when (emojis) { 1 -> 56.sp; 2 -> 44.sp; else -> 36.sp }
                            Text(
                                text = body, color = bodyColor,
                                style = MaterialTheme.typography.bodyLarge.copy(fontSize = size, lineHeight = size * 1.25f),
                                modifier = Modifier.align(if (own) Alignment.End else Alignment.Start),
                            )
                        } else Text(text = body, style = MaterialTheme.typography.bodyLarge, color = bodyColor)
                        pendingLink?.let { url ->
                            val uriHandler = androidx.compose.ui.platform.LocalUriHandler.current
                            androidx.compose.material3.AlertDialog(
                                onDismissRequest = { pendingLink = null },
                                title = { Text("Open this link?") },
                                text = { Text(url, maxLines = 6, overflow = TextOverflow.Ellipsis) },
                                confirmButton = { TextButton(onClick = { pendingLink = null; runCatching { uriHandler.openUri(url) } }) { Text("Open") } },
                                dismissButton = { TextButton(onClick = { pendingLink = null }) { Text("Cancel") } },
                            )
                        }
                    }
                    val chips = com.duochat.app.data.summarizeReactions(message.reactions, selfUid)
                    if (chips.isNotEmpty() && !message.deleted) {
                        Spacer(Modifier.height(4.dp))
                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            chips.forEach { c ->
                                Surface(
                                    shape = RoundedCornerShape(16.dp),
                                    color = if (c.mine) MaterialTheme.colorScheme.tertiary else bodyColor.copy(alpha = 0.14f),
                                    contentColor = if (c.mine) MaterialTheme.colorScheme.onTertiary else bodyColor,
                                    modifier = Modifier.clickable { onReact(message.messageId, c.emoji) },
                                ) {
                                    Text(
                                        if (c.count > 1) "${c.emoji} ${c.count}" else c.emoji,
                                        style = MaterialTheme.typography.labelLarge,
                                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                                    )
                                }
                            }
                        }
                    }
                    Spacer(Modifier.height(3.dp))
                    Row(
                        modifier = Modifier.align(Alignment.End).then(
                            if (emojis > 0) Modifier.clip(RoundedCornerShape(12.dp)).background(fill).padding(horizontal = 8.dp, vertical = 2.dp) else Modifier,
                        ),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        // The pill under a bubble-less emoji has the bubble's fill, so its text keeps the bubble's colour.
                        val pillColor = if (own && emojis > 0) LocalOnOwnFill.current else bodyColor
                        val subtle = if (own) pillColor.copy(alpha = 0.75f)
                        else MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.8f)
                        if (own && message.totalRecipients > 0 && message.deliveredTo < message.totalRecipients) {
                            Text(
                                if (message.deliveredTo == 0) "Waiting for ${message.totalRecipients} to come online" else "Delivered to ${message.deliveredTo} of ${message.totalRecipients}",
                                style = MaterialTheme.typography.labelSmall, color = subtle,
                            )
                            Spacer(Modifier.width(6.dp))
                        }
                        Text(formatTime(message.clientCreatedAt), style = MaterialTheme.typography.labelSmall, color = subtle)
                        if (own && showDelivery) {
                            Spacer(Modifier.width(4.dp))
                            DeliveryIndicator(message.deliveryState, pillColor) { onRetry(message.messageId) }
                        }
                    }
                    if (own && failed) {
                        val retryLabel = when (message.deliveryState) {
                            DeliveryState.EXPIRED -> "Expired · Retry"
                            DeliveryState.CANCELLED -> "Stopped · Retry"
                            else -> "Not delivered · Retry"
                        }
                        // A full-size target: the small status icon alone is too small to tap reliably.
                        TextButton(
                            onClick = { onRetry(message.messageId) },
                            colors = androidx.compose.material3.ButtonDefaults.textButtonColors(contentColor = bodyColor),
                            modifier = Modifier.align(Alignment.End),
                        ) { Text(retryLabel, style = MaterialTheme.typography.labelLarge) }
                    }
                    if (own && message.deliveryState == DeliveryState.FAILED && (message.file?.size ?: 0) > MAX_FILE_BYTES) {
                        Text(
                            "Files over ${formatBytes(MAX_FILE_BYTES)} need the latest PrivCord on both sides, and room on their phone: ask them to update or free some space.",
                            style = MaterialTheme.typography.bodySmall, color = bodyColor.copy(alpha = 0.8f),
                            modifier = Modifier.align(Alignment.End),
                        )
                    }
                }
            }
            DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                if (!message.deleted) Row(Modifier.padding(horizontal = 8.dp)) {
                    com.duochat.app.data.REACTION_EMOJI.forEach { e ->
                        TextButton(onClick = { menuOpen = false; onReact(message.messageId, e) }, contentPadding = PaddingValues(6.dp), modifier = Modifier.widthIn(min = 36.dp)) { Text(e) }
                    }
                }
                if (message.type == MessageType.FILE && message.file != null && !message.deleted && progress == null) DropdownMenuItem(
                    text = { Text("Save to device") },
                    leadingIcon = { Icon(Icons.Filled.Download, contentDescription = null, modifier = Modifier.size(18.dp)) },
                    onClick = { menuOpen = false; save() },
                )
                if (canReply && !message.deleted) DropdownMenuItem(
                    text = { Text("Reply") },
                    leadingIcon = { Icon(Icons.AutoMirrored.Filled.Reply, contentDescription = null, modifier = Modifier.size(18.dp)) },
                    onClick = { menuOpen = false; onReply(message) },
                )
                if (onMute != null && !own) DropdownMenuItem(
                    text = { Text("Mute this person") },
                    onClick = { menuOpen = false; onMute(message.senderId) },
                )
                if (own && showDelivery && !message.deleted) DropdownMenuItem(
                    text = { Text("Delivery details") },
                    onClick = { menuOpen = false; onDetails(message) },
                )
                if (onCancelQueued != null && own && !message.deleted &&
                    ((message.type == MessageType.TEXT && message.deliveryState == DeliveryState.QUEUED) ||
                        (message.type == MessageType.FILE &&
                            (message.deliveryState == DeliveryState.QUEUED || message.deliveryState == DeliveryState.SENT)))
                ) DropdownMenuItem(
                    text = { Text(if (message.type == MessageType.FILE) "Stop sending file" else "Cancel and remove queued send") },
                    onClick = { menuOpen = false; onCancelQueued(message.messageId, message.type == MessageType.FILE) },
                )
                if (!message.deleted) DropdownMenuItem(
                    text = { Text("Delete for me") },
                    onClick = { menuOpen = false; onDelete(message.messageId, false) },
                )
                if (own && !message.deleted && canReply) DropdownMenuItem(
                    text = { Text("Delete for everyone") },
                    onClick = { menuOpen = false; confirmEveryone = true },
                )
                if (message.type == MessageType.TEXT && !message.deleted) DropdownMenuItem(
                    text = { Text("Copy message") },
                    leadingIcon = { Icon(Icons.Filled.ContentCopy, contentDescription = null, modifier = Modifier.size(18.dp)) },
                    onClick = {
                        copySensitive(context, "PrivCord message", message.text)
                        menuOpen = false
                        // Android 13 and later confirm copies themselves; a second message would only repeat it.
                        if (android.os.Build.VERSION.SDK_INT < 33) Toast.makeText(context, "Message copied", Toast.LENGTH_SHORT).show()
                    },
                )
            }
        }
    }
    }
}

/**
 * A file. Photos, videos and voice notes show only themselves (no name, no save button): holding the message opens its
 * menu with "Save to device", and the full-screen photo viewer has the same under its ⋮. Any other file is a card with
 * its name and size; tapping it saves it.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun FileContent(
    message: ChatMessage,
    color: Color,
    loadFile: suspend (String) -> Pair<FileMeta, ByteArray>?,
    progress: Float?,
    own: Boolean,
    onSave: () -> Unit,
    onLongPress: () -> Unit,
) {
    val meta = message.file ?: return
    val context = LocalContext.current
    var viewing by remember { mutableStateOf(false) }
    // An incoming file shows while it is still arriving; load it again once it has all arrived.
    val arrived = progress == null
    // A file past this size is only ever saved, never held in memory to show it.
    val showable = meta.size <= MAX_INLINE_BYTES
    val isImage = showable && isInlineImage(meta.mime)
    val isVideo = showable && isInlineVideo(meta.mime)
    val isAudio = showable && com.duochat.app.data.isInlineAudio(meta.mime)
    // A big photo, video or recording is the whole file in memory: it loads when asked for, not as it scrolls past.
    val bigMedia = (isImage || isVideo || isAudio) && meta.size > AUTO_PREVIEW_BYTES
    var wanted by remember(message.messageId) { mutableStateOf(!bigMedia) }
    // null = still loading; a failed decode falls back to the file card.
    var imageFailed by remember(message.messageId) { mutableStateOf(false) }
    // Tapping the empty frame (or the "try again" line) loads the photo again.
    var reload by remember(message.messageId) { mutableStateOf(0) }
    val image by produceState<androidx.compose.ui.graphics.ImageBitmap?>(null, message.messageId, arrived, wanted, reload) {
        if (!isImage || !arrived || !wanted) return@produceState
        imageFailed = false
        // The message can show up a moment before its bytes are saved, so a missing file is asked for again a few times
        // before the bubble gives up (it used to stay an empty frame with a spinner for good).
        val bytes = loadArrivedBytes(loadFile, message.messageId)
        value = bytes?.let { b -> withContext(Dispatchers.IO) { runCatching { decodeUpright(b, 1200) }.getOrNull() } }
        if (value == null) imageFailed = true
    }
    // Video: read from the encrypted database into memory and played from there, with a poster frame, in place when
    // tapped. Nothing decrypted is written to the phone's storage; the bytes go when the bubble leaves the screen.
    var videoFailed by remember(message.messageId) { mutableStateOf(false) }
    var videoReload by remember(message.messageId) { mutableStateOf(0) }
    val videoBytes by produceState<ByteArray?>(null, message.messageId, arrived, wanted, videoReload) {
        value = null
        videoFailed = false
        if (!isVideo || !arrived || !wanted) return@produceState
        value = loadArrivedBytes(loadFile, message.messageId)
        videoFailed = value == null
    }
    val poster by produceState<androidx.compose.ui.graphics.ImageBitmap?>(null, videoBytes) {
        value = null
        val f = videoBytes ?: return@produceState
        value = withContext(Dispatchers.IO) {
            runCatching {
                val r = android.media.MediaMetadataRetriever()
                try {
                    r.setDataSource(BytesMediaDataSource(f))
                    // A full-size frame of an 8K clip is over 100 MB and too large to draw: ask for (or shrink to) 1280 px.
                    val frame = if (android.os.Build.VERSION.SDK_INT >= 27) {
                        r.getScaledFrameAtTime(0, android.media.MediaMetadataRetriever.OPTION_CLOSEST_SYNC, POSTER_PX, POSTER_PX)
                    } else {
                        r.getFrameAtTime(0)?.let { full ->
                            val scale = POSTER_PX.toFloat() / maxOf(full.width, full.height)
                            if (scale >= 1f) full
                            else android.graphics.Bitmap.createScaledBitmap(
                                full, (full.width * scale).toInt().coerceAtLeast(1), (full.height * scale).toInt().coerceAtLeast(1), true,
                            ).also { if (it !== full) full.recycle() }
                        }
                    }
                    frame?.asImageBitmap()
                } finally {
                    r.release()
                }
            }.getOrNull()
        }
    }
    var playing by remember(message.messageId) { mutableStateOf(false) }
    var videoPlaybackFailed by remember(message.messageId) { mutableStateOf(false) }
    val mediaShape = RoundedCornerShape(12.dp)
    Column {
        when {
            isImage && !imageFailed && wanted -> {
                // Space is held while the photo arrives or decodes, so the chat does not jump when it appears.
                androidx.compose.animation.AnimatedContent(
                    targetState = image,
                    transitionSpec = { androidx.compose.animation.fadeIn(androidx.compose.animation.core.tween(Motion.SMALL_IN)) togetherWith androidx.compose.animation.fadeOut(androidx.compose.animation.core.tween(Motion.SMALL_OUT)) },
                    contentKey = { it != null },
                    label = "photo",
                ) { bitmap ->
                    if (bitmap == null) {
                        Box(
                            Modifier.size(width = 220.dp, height = 165.dp).clip(mediaShape).background(color.copy(alpha = 0.10f))
                                .clickable(onClickLabel = "Load the photo again") { reload++ },
                            contentAlignment = Alignment.Center,
                        ) { CircularProgressIndicator(Modifier.size(22.dp), strokeWidth = 2.dp, color = color.copy(alpha = 0.7f)) }
                    } else {
                        Image(
                            bitmap = bitmap, contentDescription = "Photo. Tap to open, hold for options", contentScale = ContentScale.Fit,
                            modifier = Modifier.heightIn(max = 280.dp).clip(mediaShape)
                                .combinedClickable(onClick = { viewing = true }, onLongClick = onLongPress),
                        )
                    }
                }
            }
            isVideo && wanted -> Box(
                Modifier.fillMaxWidth().heightIn(min = 140.dp, max = 280.dp).clip(mediaShape).background(Color.Black)
                    .combinedClickable(onClick = {
                        if (videoBytes != null) {
                            videoPlaybackFailed = false
                            playing = true
                        }
                    }, onLongClick = onLongPress),
                contentAlignment = Alignment.Center,
            ) {
                val file = videoBytes
                if (playing && file != null) {
                    androidx.compose.ui.viewinterop.AndroidView(
                        factory = { c ->
                            androidx.media3.ui.PlayerView(c).apply {
                                player = androidx.media3.exoplayer.ExoPlayer.Builder(c).setAudioAttributes(androidx.media3.common.AudioAttributes.DEFAULT, true).setHandleAudioBecomingNoisy(true).build().also { p ->
                                    p.addListener(object : androidx.media3.common.Player.Listener {
                                        override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
                                            if (playWhenReady) {
                                                nowPlaying?.get()?.takeIf { it !== p }?.pause()
                                                nowPlaying = java.lang.ref.WeakReference(p)
                                            }
                                        }
                                        override fun onPlayerError(error: androidx.media3.common.PlaybackException) {
                                            videoPlaybackFailed = true
                                            playing = false
                                        }
                                    })
                                    p.setMediaSource(memoryMediaSource(file))
                                    p.prepare()
                                    p.playWhenReady = true
                                }
                            }
                        },
                        onRelease = { view ->
                            val player = view.player
                            view.player = null
                            if (nowPlaying?.get() === player) nowPlaying = null
                            player?.release()
                        },
                        modifier = Modifier.fillMaxWidth().heightIn(min = 140.dp, max = 280.dp),
                    )
                } else {
                    poster?.let { Image(bitmap = it, contentDescription = null, contentScale = ContentScale.Fit, modifier = Modifier.fillMaxSize()) }
                    if (file == null) {
                        if (videoFailed) {
                            androidx.compose.material3.TextButton(onClick = { videoReload++ }) {
                                Text("Video could not be loaded. Try again", color = Color.White)
                            }
                        } else CircularProgressIndicator(Modifier.size(28.dp), strokeWidth = 2.dp, color = Color.White)
                    }
                    else if (videoPlaybackFailed) {
                        Surface(color = Color.Black.copy(alpha = 0.65f), contentColor = Color.White, shape = mediaShape) {
                            Text("Video could not be played. Tap to retry", modifier = Modifier.padding(8.dp))
                        }
                    }
                    else Surface(shape = CircleShape, color = Color.Black.copy(alpha = 0.45f), contentColor = Color.White) {
                        Icon(Icons.Filled.PlayArrow, contentDescription = "Play video", modifier = Modifier.padding(10.dp).size(36.dp))
                    }
                }
            }
            isAudio && wanted -> VoiceNote(message.messageId, arrived, meta.size, color, loadFile)
            else -> Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.clip(RoundedCornerShape(10.dp))
                    .combinedClickable(onClick = onSave, onLongClick = onLongPress, onClickLabel = "Save ${meta.name.ifBlank { "file" }}")
                    .padding(vertical = 2.dp),
            ) {
                Icon(Icons.AutoMirrored.Filled.InsertDriveFile, contentDescription = null, tint = color, modifier = Modifier.size(28.dp))
                Spacer(Modifier.width(8.dp))
                Column(Modifier.weight(1f, fill = false)) {
                    Text(meta.name.ifBlank { "File" }, style = MaterialTheme.typography.bodyMedium, color = color, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(
                        if (meta.size > NOT_BACKED_UP_BYTES) "${formatBytes(meta.size)} · not included in backups" else formatBytes(meta.size),
                        style = MaterialTheme.typography.labelSmall, color = color.copy(alpha = 0.75f),
                    )
                }
                Spacer(Modifier.width(8.dp))
                Icon(Icons.Filled.Download, contentDescription = null, tint = color.copy(alpha = 0.8f), modifier = Modifier.size(20.dp))
            }
        }
        if (bigMedia && !wanted) {
            androidx.compose.material3.TextButton(onClick = { wanted = true }) { Text("Load preview (${formatBytes(meta.size)})") }
        }
        if (isImage && imageFailed && wanted) {
            androidx.compose.material3.TextButton(onClick = { reload++ }) { Text("Photo could not be shown. Try again") }
        }
        if (progress != null) {
            val safe = if (progress.isFinite()) progress.coerceIn(0f, 1f) else 0f
            val percent = (safe * 100).toInt()
            Row(
                modifier = Modifier.fillMaxWidth().padding(top = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                // Nothing has arrived yet: the sender is offline or still connecting, so say that rather than a bare 0%.
                val modifier = Modifier.weight(1f).height(4.dp).clip(CircleShape).semantics { contentDescription = "Transfer progress" }
                // Only nothing at all counts as waiting: a big file under 1% is already moving. Our own file waits for
                // the other side, not for a sender.
                val waiting = safe == 0f
                if (waiting) LinearProgressIndicator(modifier = modifier, color = color, trackColor = color.copy(alpha = 0.2f))
                else LinearProgressIndicator(progress = { safe }, modifier = modifier, color = color, trackColor = color.copy(alpha = 0.2f), drawStopIndicator = {})
                Text(
                    when {
                        !waiting -> "$percent%"
                        own -> "Waiting for them to come online"
                        else -> "Waiting for the sender"
                    },
                    style = MaterialTheme.typography.labelSmall, color = color,
                )
            }
        }
    }
    if (viewing) PhotoViewer(
        preview = image,
        load = { loadFile(message.messageId)?.second?.let { decodeUpright(it, 2600) } },
        onSave = onSave,
        onClose = { viewing = false },
    )
}

/**
 * The full-screen photo: grows in from a little smaller, pinch or double-tap to zoom, drag to look around when zoomed,
 * tap to close. The ⋮ menu saves it to the phone.
 */
@Composable
private fun PhotoViewer(
    preview: androidx.compose.ui.graphics.ImageBitmap?,
    load: suspend () -> androidx.compose.ui.graphics.ImageBitmap?,
    onSave: () -> Unit,
    onClose: () -> Unit,
) {
    // Full-size copy, decoded only while the viewer is open.
    val full by produceState<androidx.compose.ui.graphics.ImageBitmap?>(null) {
        value = try {
            withContext(Dispatchers.IO) { load() }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            // The existing thumbnail remains usable if the full-size decode fails.
            null
        }
    }
    androidx.compose.ui.window.Dialog(
        onDismissRequest = onClose,
        properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        val shown = remember { androidx.compose.animation.core.MutableTransitionState(false) }.apply { targetState = true }
        var scale by remember { mutableStateOf(1f) }
        var offset by remember { mutableStateOf(androidx.compose.ui.geometry.Offset.Zero) }
        val shownScale by androidx.compose.animation.core.animateFloatAsState(scale, Motion.settle(), label = "zoom")
        var menu by remember { mutableStateOf(false) }
        Box(Modifier.fillMaxSize().background(Color.Black), contentAlignment = Alignment.Center) {
            androidx.compose.animation.AnimatedVisibility(
                visibleState = shown,
                enter = androidx.compose.animation.fadeIn(androidx.compose.animation.core.tween(Motion.SMALL_IN)) +
                    androidx.compose.animation.scaleIn(androidx.compose.animation.core.tween(Motion.SCREEN_IN, easing = Motion.Decelerate), initialScale = 0.9f),
            ) {
                val big = full ?: preview
                if (big != null) {
                    Image(
                        bitmap = big, contentDescription = "Photo", contentScale = ContentScale.Fit,
                        modifier = Modifier.fillMaxSize()
                            .pointerInput(Unit) {
                                detectTapGestures(
                                    onTap = { if (scale > 1f) { scale = 1f; offset = androidx.compose.ui.geometry.Offset.Zero } else onClose() },
                                    onDoubleTap = { if (scale > 1f) { scale = 1f; offset = androidx.compose.ui.geometry.Offset.Zero } else scale = 2.5f },
                                )
                            }
                            .pointerInput(Unit) {
                                detectTransformGestures { _, pan, zoom, _ ->
                                    scale = (scale * zoom).coerceIn(1f, 5f)
                                    offset = if (scale > 1f) offset + pan else androidx.compose.ui.geometry.Offset.Zero
                                }
                            }
                            .graphicsLayer {
                                scaleX = shownScale
                                scaleY = shownScale
                                translationX = offset.x
                                translationY = offset.y
                            },
                    )
                } else {
                    CircularProgressIndicator(color = Color.White)
                }
            }
            Row(Modifier.align(Alignment.TopEnd).windowInsetsPadding(WindowInsets.safeDrawing).padding(8.dp)) {
                Box {
                    IconButton(onClick = { menu = true }) { Icon(Icons.Filled.MoreVert, contentDescription = "More", tint = Color.White) }
                    DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                        DropdownMenuItem(
                            text = { Text("Save to device") },
                            leadingIcon = { Icon(Icons.Filled.Download, contentDescription = null, modifier = Modifier.size(18.dp)) },
                            onClick = { menu = false; onSave() },
                        )
                    }
                }
                IconButton(onClick = onClose) { Icon(Icons.Filled.Close, contentDescription = "Close", tint = Color.White) }
            }
        }
    }
}

@Composable
private fun DeliveryIndicator(state: DeliveryState, ink: Color, onRetry: () -> Unit) {
    val context = LocalContext.current
    val label = when (state) {
        DeliveryState.QUEUED -> "Waiting for a connection. PrivCord will retry automatically."
        DeliveryState.SENT -> "Sent. Waiting for delivery confirmation."
        DeliveryState.DELIVERED -> "Delivered to at least one of their devices"
        DeliveryState.READ -> "Read on at least one of their devices"
        DeliveryState.FAILED -> "Not delivered. Tap to retry."
        DeliveryState.EXPIRED -> "Delivery window expired. Tap to retry."
        DeliveryState.CANCELLED -> "Sending stopped. Tap to retry."
    }
    val icon = when (state) {
        DeliveryState.QUEUED -> Icons.Filled.Schedule
        DeliveryState.FAILED, DeliveryState.EXPIRED, DeliveryState.CANCELLED -> Icons.Filled.ErrorOutline
        DeliveryState.READ -> Icons.Filled.DoneAll
        else -> Icons.Filled.Check
    }
    Icon(
        icon, contentDescription = label, tint = ink,
        modifier = Modifier.clickable {
            if (state.offersManualRetry) onRetry()
            else Toast.makeText(context, label, Toast.LENGTH_SHORT).show()
        }.padding(5.dp).size(16.dp),
    )
}

@Composable
private fun Composer(
    connected: Boolean,
    isChannel: Boolean = false,
    mentions: List<MentionChoice> = emptyList(),
    draftId: String = "",
    draftAccount: String = "",
    pendingDrafts: PendingDrafts? = null,
    draftRevision: Long = 0L,
    draftTool: ChatTool? = null,
    draftSave: ((String, String, String, (Result<String>) -> Unit) -> Unit)? = null,
    modifier: Modifier = Modifier,
    replyingTo: ChatMessage?,
    replyName: String?,
    onCancelReply: () -> Unit,
    onSend: (String, (Result<Unit>) -> Unit) -> Unit,
    onSendFile: (String, String, ByteArray, (Result<Unit>) -> Unit) -> Unit,
    onSendBigFile: (String, String, java.io.File, (Result<Unit>) -> Unit) -> Unit = { _, _, _, done -> done(Result.failure(IllegalStateException("Not available."))) },
    scheduled: List<com.duochat.app.data.ScheduledMessage> = emptyList(),
    onSchedule: (String, Long, (Result<Unit>) -> Unit) -> Unit = { _, _, done -> done(Result.failure(IllegalStateException("Not available."))) },
    quickTimes: ((List<Pair<String, Long>>) -> Unit) -> Unit = { it(emptyList()) },
    onCancelScheduled: (String, (Result<Unit>) -> Unit) -> Unit = { _, done -> done(Result.failure(IllegalStateException("Not available."))) },
    attaching: AppViewModel.Attaching? = null,
    onSendPicked: (List<Uri>) -> Unit = {},
    onSendCapturedPhoto: (java.io.File) -> Unit = {},
    onCancelAttach: () -> Unit = {},
    onAttachErrorShown: (AppViewModel.Attaching) -> Unit = {},
    onRetryCapture: (AppViewModel.Attaching) -> Unit = {},
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var text by remember(draftAccount, draftId) { mutableStateOf(pendingDrafts?.get(draftAccount, draftId)?.text ?: "") }
    var error by remember(draftAccount, draftId) { mutableStateOf(
        if (pendingDrafts?.get(draftAccount, draftId)?.conflict == true) "A linked device changed this draft. Keep typing to save this version." else null
    ) }
    var editRevision by remember(draftAccount, draftId) { mutableStateOf(pendingDrafts?.revision(draftAccount, draftId) ?: 0L) }
    var draftBase by remember(draftAccount, draftId) { mutableStateOf(pendingDrafts?.get(draftAccount, draftId)?.base) }
    var dirtyDraft by remember(draftAccount, draftId) { mutableStateOf(pendingDrafts?.get(draftAccount, draftId) != null && draftSave != null) }
    var savingDraft by remember(draftAccount, draftId) { mutableStateOf(false) }
    var leavingDraft by remember(draftAccount, draftId) { mutableStateOf(false) }
    var draftConflict by remember(draftAccount, draftId) { mutableStateOf(pendingDrafts?.get(draftAccount, draftId)?.conflict == true) }
    var saveFailures by remember(draftAccount, draftId) { mutableStateOf(0) }

    fun editDraft(value: String) {
        editRevision++
        text = value
        draftConflict = false
        saveFailures = 0
        dirtyDraft = draftSave != null
        if (dirtyDraft) {
            pendingDrafts?.put(draftAccount, draftId, value, draftBase, false)?.let { editRevision = it }
        }
    }
    fun ownsDraftRevision(): Boolean = pendingDrafts == null || draftSave == null ||
        pendingDrafts.revision(draftAccount, draftId) == editRevision
    fun flushDraft() {
        val base = draftBase ?: return
        if (savingDraft || draftConflict || !dirtyDraft || draftSave == null || !ownsDraftRevision()) return
        val pending = text
        val pendingRevision = editRevision
        savingDraft = true
        val payload = org.json.JSONObject().put("expected", base).put("text", pending)
        draftSave("set_draft", draftId, payload.toString()) { result ->
            val saved = result.getOrNull()?.let { runCatching { org.json.JSONObject(it) }.getOrNull() }
            val accepted = saved?.opt("saved") as? Boolean
            val current = saved?.opt("current") as? String
            val valid = accepted != null && current != null
            val applied = draftWasApplied(accepted, current, pending)
            if (valid) draftBase = current
            if (applied) {
                pendingDrafts?.saved(draftAccount, draftId, pending, pendingRevision)
                if (editRevision == pendingRevision) dirtyDraft = false
                else pendingDrafts?.updateBase(draftAccount, draftId, text, current, false, editRevision)
                saveFailures = 0
            } else if (valid && accepted == false) {
                draftConflict = true
                pendingDrafts?.updateBase(draftAccount, draftId, text, current, true, editRevision)
                error = "A linked device changed this draft. Keep typing to save this version."
            } else {
                // A storage/connection error is not a confirmed conflict. Keep the local edit for retry.
                saveFailures = (saveFailures + 1).coerceAtMost(Int.MAX_VALUE - 1)
                error = "Could not save the draft yet. Retrying."
            }
            savingDraft = false
            if (leavingDraft && applied && dirtyDraft) flushDraft()
        }
    }
    LaunchedEffect(draftAccount, draftId, draftRevision, savingDraft) {
        if (draftTool == null || savingDraft || dirtyDraft && draftBase != null) return@LaunchedEffect
        var failures = 0
        while (true) {
            val raw = draftTool("draft", draftId, "").getOrNull()
            val current = raw?.let { runCatching { org.json.JSONArray("[$it]").opt(0) as? String }.getOrNull() }
            if (current != null && !savingDraft) {
                draftBase = current
                if (!dirtyDraft) text = current
                else {
                    // A restored local edit whose prior base was unavailable must not silently replace a remote draft.
                    val conflict = current.isNotEmpty() && current != text
                    draftConflict = conflict
                    pendingDrafts?.updateBase(draftAccount, draftId, text, current, conflict, editRevision)
                    if (conflict) error = "A linked device changed this draft. Keep typing to save this version."
                }
                break
            }
            if (savingDraft || dirtyDraft && draftBase != null) break
            // Initial load failures used to leave draftBase null forever, and then no edit could be saved.
            kotlinx.coroutines.delay((1_000L shl failures).coerceAtMost(15_000L))
            failures = (failures + 1).coerceAtMost(4)
        }
    }
    LaunchedEffect(text, draftBase, savingDraft, saveFailures) {
        if (dirtyDraft && !savingDraft && !draftConflict && draftBase != null) {
            kotlinx.coroutines.delay((400L shl saveFailures.coerceAtMost(5)).coerceAtMost(12_000L))
            flushDraft()
        }
    }
    androidx.compose.runtime.DisposableEffect(draftAccount, draftId) {
        onDispose { leavingDraft = true; flushDraft() }
    }

    var sending by remember(draftAccount, draftId) { mutableStateOf(false) }
    // Typing "@" at the end of the message offers the members whose name fits what follows it.
    val suggestions = remember(text, mentions) { mentionQuery(text)?.let { mentionSuggestions(it, mentions) }.orEmpty() }
    val outgoing = remember(text, mentions) { encodeMentions(text, mentions) }
    val length = countCodePoints(outgoing)
    val overLimit = length > MAX_TEXT_LENGTH
    val canSend = !sending && text.trim().isNotEmpty() && !overLimit

    fun claimSubmission(): Long {
        if (editRevision == 0L && pendingDrafts != null && draftSave != null) {
            editRevision = pendingDrafts.claim(draftAccount, draftId)
        }
        return editRevision
    }
    fun finishSubmission(result: Result<Unit>, submittedRevision: Long, failure: String) {
        sending = false
        result.onSuccess {
            // An asynchronous queue/schedule result only owns the text it submitted, not what was typed in the meantime.
            if (editRevision == submittedRevision && ownsDraftRevision()) {
                editDraft("")
                error = null
                if (leavingDraft) flushDraft()
            }
        }.onFailure { error = it.message ?: failure }
    }
    fun send() {
        if (!canSend || sending) return
        val submitted = claimSubmission()
        sending = true
        onSend(outgoing) { result -> finishSubmission(result, submitted, "Message could not be queued.") }
    }

    fun scheduleDraft(body: String, submitted: Long, at: Long) {
        if (sending || leavingDraft || body.isBlank()) return
        if (countCodePoints(body) > MAX_TEXT_LENGTH) {
            error = "Message is too long to schedule."
            return
        }
        if (at <= System.currentTimeMillis()) {
            error = "Choose a time in the future."
            return
        }
        sending = true
        onSchedule(body, at) { result -> finishSubmission(result, submitted, "Could not schedule that.") }
    }
    // The system's own date and time pickers. Keep the text that opened them, even if the composer changes while open.
    fun pickTimeAndSchedule() {
        val body = outgoing
        val submitted = claimSubmission()
        val now = java.util.Calendar.getInstance()
        android.app.DatePickerDialog(context, { _, y, m, d ->
            android.app.TimePickerDialog(context, { _, h, min ->
                val at = java.util.Calendar.getInstance().apply { set(y, m, d, h, min, 0); set(java.util.Calendar.MILLISECOND, 0) }.timeInMillis
                scheduleDraft(body, submitted, at)
            }, now.get(java.util.Calendar.HOUR_OF_DAY), now.get(java.util.Calendar.MINUTE), android.text.format.DateFormat.is24HourFormat(context)).show()
        }, now.get(java.util.Calendar.YEAR), now.get(java.util.Calendar.MONTH), now.get(java.util.Calendar.DAY_OF_MONTH)).show()
    }

    // Send later: ready-made times from the engine (in an hour, this evening, tomorrow morning), or pick a day and time.
    var quickChoices by remember(draftId) { mutableStateOf<List<Pair<String, Long>>?>(null) }
    quickChoices?.let { choices ->
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { quickChoices = null },
            title = { Text("Send later") },
            text = {
                Column {
                    choices.forEach { (label, at) ->
                        TextButton(onClick = {
                            quickChoices = null
                            scheduleDraft(outgoing, claimSubmission(), at)
                        }) { Text(label + " · " + android.text.format.DateFormat.getTimeFormat(context).format(java.util.Date(at))) }
                    }
                    TextButton(onClick = { quickChoices = null; pickTimeAndSchedule() }) { Text("Pick a date and time…") }
                }
            },
            confirmButton = { TextButton(onClick = { quickChoices = null }) { Text("Cancel") } },
        )
    }

    /** A big file being copied for sending: its name, and how far the copy is (or -1 when the size is not known). */
    // The reading and sending run in the ViewModel, so turning the phone or going Back does not drop the remaining files.
    val preparing = attaching?.let { a -> a.label?.let { it to a.fraction } }
    LaunchedEffect(attaching) {
        val shown = attaching
        val message = shown?.error
        if (shown != null && message != null) {
            error = message
            if (shown.retryCapture == null) onAttachErrorShown(shown)
        }
    }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris: List<Uri> ->
        com.duochat.app.engine.Diag.log("ui", "attach: picker returned", "count=${uris.size} authority=${uris.firstOrNull()?.authority}")
        error = null
        if (uris.isNotEmpty()) onSendPicked(uris)
    }

    // The system photo picker (the gallery): up to 5 photos or videos at once, no storage permission needed.
    val gallery = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(5)) { uris: List<Uri> ->
        error = null
        if (uris.isNotEmpty()) onSendPicked(uris)
    }
    // "Take a photo": the camera app writes into our cache through a FileProvider; the picture is then sent like a picked file.
    var photoPath by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf<String?>(null) }
    var attachMenu by remember { mutableStateOf(false) }
    // An image on the clipboard (copied in the gallery, a browser or the keyboard) is offered as a one-tap send:
    // the text field itself cannot receive pasted images.
    // Only the clip's description is read to decide whether to offer it (that shows no "pasted from your clipboard"
    // notice and pulls no copied text into the app); the image itself is read when the person taps the chip. The clip is
    // told apart by its timestamp, kept across rotation so an image already sent is not offered again.
    var clipImage by remember { mutableStateOf<Long?>(null) }
    var clipUsed by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf<Long?>(null) }
    val clipboard = remember { context.getSystemService(android.content.ClipboardManager::class.java) }
    fun lookAtClipboard() {
        val d = runCatching { clipboard?.primaryClipDescription }.getOrNull()
        clipImage = if (d != null && d.hasMimeType("image/*")) d.timestamp else null
    }
    androidx.compose.runtime.DisposableEffect(clipboard) {
        val listener = android.content.ClipboardManager.OnPrimaryClipChangedListener { lookAtClipboard() }
        clipboard?.addPrimaryClipChangedListener(listener)
        onDispose { clipboard?.removePrimaryClipChangedListener(listener) }
    }
    // Android lets only the focused window read the clipboard and tells a backgrounded app nothing about changes,
    // so it is read again each time this window gains focus (coming back from the gallery or a browser).
    val windowFocused = androidx.compose.ui.platform.LocalWindowInfo.current.isWindowFocused
    LaunchedEffect(windowFocused) { if (windowFocused) lookAtClipboard() }
    val takePicture = rememberLauncherForActivityResult(ActivityResultContracts.TakePicture()) { saved: Boolean ->
        val file = photoPath?.let { checkedCameraCapture(context.cacheDir, java.io.File(it)) }
        photoPath = null
        if (saved && file != null && file.length() > 0) {
            onSendCapturedPhoto(file)
        } else file?.delete()
    }
    fun launchCamera() {
        val dir = java.io.File(context.cacheDir, "camera").apply { mkdirs() }
        // Pictures already sent stay in the cache: clear the old ones (not a photo just taken and still being sent).
        dir.listFiles()?.filter { System.currentTimeMillis() - it.lastModified() > 3_600_000 }?.forEach { it.delete() }
        val file = try {
            java.io.File.createTempFile("photo-", ".jpg", dir)
        } catch (_: java.io.IOException) {
            error = "Could not prepare a file for the camera."
            return
        }
        photoPath = file.path
        try {
            takePicture.launch(androidx.core.content.FileProvider.getUriForFile(context, "${context.packageName}.camera", file))
        } catch (_: android.content.ActivityNotFoundException) {
            photoPath = null
            checkedCameraCapture(context.cacheDir, file)?.delete()
            error = "No camera app found on this phone."
        }
    }
    // The app declares the camera permission (for the QR scanner), so the camera app only opens once it is granted.
    val cameraPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) launchCamera() else error = "Allow the camera in Settings to take a photo."
    }

    // Starting a reply (a swipe or the menu) puts the cursor in the field, ready to type.
    val field = remember { androidx.compose.ui.focus.FocusRequester() }
    LaunchedEffect(replyingTo?.messageId) { if (replyingTo != null) runCatching { field.requestFocus() } }
    var recorder by remember { mutableStateOf<android.media.MediaRecorder?>(null) }
    var recordFile by remember { mutableStateOf<java.io.File?>(null) }
    var recordStart by remember { mutableStateOf(0L) }
    // The recorder stops by itself at its 5-minute limit; it is then sent as it is (see below).
    var recordLimitHit by remember { mutableStateOf(false) }
    val sendVoiceNote by androidx.compose.runtime.rememberUpdatedState(onSendBigFile)
    androidx.compose.runtime.DisposableEffect(Unit) {
        onDispose {
            val r = recorder; val f = recordFile
            val ok = runCatching { r?.stop() }.isSuccess || recordLimitHit
            r?.release()
            // Turning the phone rebuilds the screen: a note being recorded is sent as it is instead of being lost.
            val rotating = (context as? android.app.Activity)?.isChangingConfigurations == true
            if (r != null && f != null && ok && rotating && f.length() > 0) sendVoiceNote("voice-note.m4a", "audio/mp4", f) { }
            else f?.delete()
        }
    }
    fun startRecording() {
        runCatching {
            val f = java.io.File(context.cacheDir, "voice-${System.currentTimeMillis()}.m4a")
            @Suppress("DEPRECATION")
            val r = if (android.os.Build.VERSION.SDK_INT >= 31) android.media.MediaRecorder(context) else android.media.MediaRecorder()
            r.setAudioSource(android.media.MediaRecorder.AudioSource.MIC)
            r.setOutputFormat(android.media.MediaRecorder.OutputFormat.MPEG_4)
            r.setAudioEncoder(android.media.MediaRecorder.AudioEncoder.AAC)
            r.setAudioEncodingBitRate(48_000)
            r.setAudioSamplingRate(32_000)
            r.setMaxDuration(5 * 60_000)
            r.setOnInfoListener { _, what, _ ->
                if (what == android.media.MediaRecorder.MEDIA_RECORDER_INFO_MAX_DURATION_REACHED) recordLimitHit = true
            }
            r.setOutputFile(f.path)
            r.prepare(); r.start()
            recorder = r; recordFile = f; recordStart = System.currentTimeMillis(); error = null; recordLimitHit = false
        }.onFailure { error = "Could not start recording." }
    }
    fun stopRecording(send: Boolean, atLimit: Boolean = false) {
        val r = recorder; val f = recordFile
        recorder = null; recordFile = null
        // After the recorder stopped itself at its limit the file is already complete, even where stop() then throws.
        val ok = runCatching { r?.stop() }.isSuccess || atLimit
        r?.release()
        if (!send || !ok || f == null) { f?.delete(); return }
        scope.launch {
            val bytes = withContext(Dispatchers.IO) { runCatching { f.readBytes() }.getOrNull().also { f.delete() } }
            if (bytes == null || bytes.isEmpty()) { error = "Recording was empty."; return@launch }
            onSendFile("voice-note.m4a", "audio/mp4", bytes) { r2 -> r2.exceptionOrNull()?.let { error = it.message } }
        }
    }
    // At the limit the recorder has already stopped while the screen still showed it running: send what was recorded
    // and say so, instead of a note that silently ends at 5:00 (or is lost when stop() then fails).
    LaunchedEffect(recordLimitHit) {
        if (recordLimitHit && recorder != null) {
            recordLimitHit = false
            stopRecording(true, atLimit = true)
            error = "Voice notes stop at 5 minutes. The first 5 minutes were sent."
        }
    }
    val micPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) startRecording() else error = "Allow the microphone to record voice notes."
    }

    Surface(modifier = modifier, color = MaterialTheme.colorScheme.background) {
        Column(modifier = Modifier.fillMaxWidth().padding(start = 10.dp, end = 10.dp, top = 6.dp, bottom = 10.dp)) {
            // The reply bar slides open above the field; it keeps showing the last message while it slides shut.
            var lastReply by remember { mutableStateOf(replyingTo) }
            if (replyingTo != null) lastReply = replyingTo
            androidx.compose.animation.AnimatedVisibility(
                visible = replyingTo != null,
                enter = androidx.compose.animation.expandVertically(Motion.settle(), expandFrom = Alignment.Bottom) + androidx.compose.animation.fadeIn(androidx.compose.animation.core.tween(Motion.SMALL_IN)),
                exit = androidx.compose.animation.shrinkVertically(androidx.compose.animation.core.tween(Motion.SMALL_OUT, easing = Motion.Accelerate), shrinkTowards = Alignment.Bottom) + androidx.compose.animation.fadeOut(androidx.compose.animation.core.tween(Motion.SMALL_OUT)),
            ) {
                val replyingTo = lastReply ?: return@AnimatedVisibility
                Row(
                    modifier = Modifier.fillMaxWidth().padding(bottom = 6.dp).clip(MaterialTheme.shapes.medium)
                        .background(MaterialTheme.colorScheme.surfaceContainerHigh).padding(start = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
                        Text("Replying to ${replyName ?: "them"}", style = MaterialTheme.typography.labelMedium)
                        Text(
                            if (replyingTo.type == MessageType.FILE) "\uD83D\uDCCE ${replyingTo.text}" else replyingTo.text,
                            style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    IconButton(onClick = onCancelReply) { Icon(Icons.Filled.Close, contentDescription = "Cancel reply") }
                }
            }
            preparing?.let { (label, fraction) ->
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp)) {
                    Text(label, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(end = 8.dp))
                    if (fraction >= 0f) {
                        LinearProgressIndicator(progress = { fraction }, modifier = Modifier.weight(1f).height(4.dp).clip(CircleShape))
                    } else {
                        LinearProgressIndicator(modifier = Modifier.weight(1f).height(4.dp).clip(CircleShape))
                    }
                    if (fraction >= 0f) TextButton(onClick = onCancelAttach) { Text("Cancel") }
                }
            }
            var lastError by remember { mutableStateOf(error) }
            if (error != null) lastError = error
            androidx.compose.animation.AnimatedVisibility(
                visible = error != null,
                enter = androidx.compose.animation.expandVertically(Motion.settle()) + androidx.compose.animation.fadeIn(),
                exit = androidx.compose.animation.shrinkVertically(androidx.compose.animation.core.tween(Motion.SMALL_OUT)) + androidx.compose.animation.fadeOut(androidx.compose.animation.core.tween(Motion.SMALL_OUT)),
            ) {
                Text(lastError.orEmpty(), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(bottom = 6.dp))
            }
            attaching?.takeIf { it.retryCapture != null }?.let { shown ->
                Row {
                    TextButton(onClick = { error = null; onRetryCapture(shown) }) { Text("Retry photo") }
                    TextButton(onClick = { error = null; onAttachErrorShown(shown) }) { Text("Discard photo") }
                }
            }
            // Messages waiting for their time in this chat.
            if (scheduled.isNotEmpty()) {
                val fmt = remember { java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM, java.text.DateFormat.SHORT) }
                Column(Modifier.heightIn(max = 128.dp).verticalScroll(rememberScrollState())) {
                scheduled.forEach { m ->
                    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp)) {
                        Text(
                            fmt.format(java.util.Date(m.at)) + " · " + displayMentions(m.text).first,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        TextButton(onClick = {
                            onCancelScheduled(m.id) { result ->
                                result.onFailure { error = it.message ?: "Could not cancel the scheduled message." }
                            }
                        }) { Text("Cancel") }
                    }
                }
                }
            }
            if (!isChannel && clipImage != null && clipImage != clipUsed && recorder == null) androidx.compose.material3.AssistChip(
                onClick = {
                    val stamp = clipImage
                    val uri = runCatching { clipboard?.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.uri }.getOrNull()
                    clipUsed = stamp
                    if (uri != null) onSendPicked(listOf(uri))
                },
                label = { Text("Send the copied image") },
                leadingIcon = { Icon(Icons.Filled.AttachFile, contentDescription = null, modifier = Modifier.size(18.dp)) },
                modifier = Modifier.padding(bottom = 8.dp),
            )
            if (suggestions.isNotEmpty()) androidx.compose.material3.Surface(
                shape = MaterialTheme.shapes.large,
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
                modifier = Modifier.fillMaxWidth().padding(bottom = 8.dp),
            ) {
                Column {
                    suggestions.forEach { choice ->
                        Text(
                            "@${choice.label}",
                            style = MaterialTheme.typography.bodyLarge,
                            color = MaterialTheme.colorScheme.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 48.dp)
                                .clickable { editDraft(applyMention(text, choice)) }
                                .padding(horizontal = 16.dp, vertical = 12.dp),
                        )
                    }
                }
            }
            // Typing and recording swap places: the recording bar rises in, the field comes back when it ends.
            androidx.compose.animation.AnimatedContent(
                targetState = recorder != null,
                transitionSpec = {
                    (androidx.compose.animation.fadeIn(androidx.compose.animation.core.tween(Motion.SMALL_IN, delayMillis = 40)) +
                        androidx.compose.animation.slideInVertically(Motion.settle()) { it / 2 }) togetherWith
                        androidx.compose.animation.fadeOut(androidx.compose.animation.core.tween(Motion.SMALL_OUT))
                },
                modifier = Modifier.fillMaxWidth(),
                label = "composer",
            ) { isRecording ->
            if (isRecording) {
                // Recording: a red dot, how long it has run, cancel, and send.
                var elapsed by remember { mutableStateOf(0L) }
                LaunchedEffect(recordStart) {
                    while (true) {
                        elapsed = (System.currentTimeMillis() - recordStart) / 1000
                        kotlinx.coroutines.delay(250)
                    }
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
                ) {
                    // The dot pulses while the microphone is live.
                    val live by androidx.compose.animation.core.rememberInfiniteTransition(label = "live").animateFloat(
                        initialValue = 1f, targetValue = 0.35f, label = "live",
                        animationSpec = androidx.compose.animation.core.infiniteRepeatable(
                            androidx.compose.animation.core.tween(700, easing = Motion.Standard),
                            androidx.compose.animation.core.RepeatMode.Reverse,
                        ),
                    )
                    Box(Modifier.padding(start = 12.dp).size(10.dp).graphicsLayer { alpha = live }.clip(CircleShape).background(MaterialTheme.colorScheme.error))
                    Spacer(Modifier.width(10.dp))
                    Text(
                        "%d:%02d".format(elapsed / 60, elapsed % 60),
                        style = MaterialTheme.typography.titleMedium,
                        modifier = Modifier.weight(1f),
                    )
                    TextButton(onClick = { stopRecording(false) }) { Text("Cancel") }
                    Spacer(Modifier.width(4.dp))
                    RoundAction(onClick = { stopRecording(true) }, enabled = true, description = "Send voice note") {
                        Icon(Icons.AutoMirrored.Filled.Send, contentDescription = null)
                    }
                }
            } else Row(verticalAlignment = Alignment.Bottom) {
                // One rounded field holding the attach button and the text; the round send/record button sits beside it.
                Row(
                    verticalAlignment = Alignment.Bottom,
                    // 28 dp corners on a 56 dp field: the ends are exact half circles.
                    modifier = Modifier.weight(1f).clip(RoundedCornerShape(28.dp)).background(MaterialTheme.colorScheme.surfaceContainerHigh)
                        .padding(start = if (isChannel) 6.dp else 4.dp),
                ) {
                // The clip sits centred on the first line (a one-line field is 56 dp tall) and stays there as text grows.
                if (!isChannel) Box(Modifier.height(56.dp), contentAlignment = Alignment.Center) {
                    IconButton(onClick = { attachMenu = true }, modifier = Modifier.size(48.dp)) {
                        Icon(Icons.Filled.AttachFile, contentDescription = "Attach a file or take a photo", tint = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    DropdownMenu(expanded = attachMenu, onDismissRequest = { attachMenu = false }) {
                        DropdownMenuItem(text = { Text("Take a photo") }, onClick = {
                            attachMenu = false
                            if (androidx.core.content.ContextCompat.checkSelfPermission(context, android.Manifest.permission.CAMERA) == android.content.pm.PackageManager.PERMISSION_GRANTED) launchCamera()
                            else cameraPermission.launch(android.Manifest.permission.CAMERA)
                        })
                        DropdownMenuItem(text = { Text("Choose from gallery") }, onClick = {
                            attachMenu = false
                            gallery.launch(androidx.activity.result.PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageAndVideo))
                        })
                        DropdownMenuItem(text = { Text("Choose a file (up to 2 GB)") }, onClick = {
                            attachMenu = false
                            picker.launch(arrayOf("*/*"))
                        })
                    }
                }
                // A plain field with its own padding: the stock TextField adds 16 dp before the text, which left a wide gap after the clip.
                val fieldSource = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
                androidx.compose.foundation.text.BasicTextField(
                    value = text,
                    onValueChange = {
                        if (countCodePoints(it) <= MAX_TEXT_LENGTH + 200) {
                            editDraft(it)
                            if (error != null) error = null
                        }
                    },
                    modifier = Modifier.weight(1f).heightIn(min = 56.dp).focusRequester(field),
                    maxLines = 6,
                    keyboardOptions = KeyboardOptions(
                        imeAction = ImeAction.Send,
                        capitalization = androidx.compose.ui.text.input.KeyboardCapitalization.Sentences,
                    ),
                    keyboardActions = KeyboardActions(onSend = { send() }),
                    textStyle = MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface),
                    cursorBrush = androidx.compose.ui.graphics.SolidColor(MaterialTheme.colorScheme.primary),
                    interactionSource = fieldSource,
                    decorationBox = { inner ->
                        androidx.compose.material3.TextFieldDefaults.DecorationBox(
                            value = text,
                            innerTextField = inner,
                            enabled = true,
                            singleLine = false,
                            visualTransformation = androidx.compose.ui.text.input.VisualTransformation.None,
                            interactionSource = fieldSource,
                            placeholder = { Text(if (connected) "Message" else "Message (sent when you connect)", maxLines = 1, overflow = TextOverflow.Ellipsis) },
                            contentPadding = PaddingValues(start = 4.dp, end = 12.dp, top = 16.dp, bottom = 16.dp),
                            colors = androidx.compose.material3.TextFieldDefaults.colors(
                                focusedContainerColor = Color.Transparent,
                                unfocusedContainerColor = Color.Transparent,
                                disabledContainerColor = Color.Transparent,
                                focusedIndicatorColor = Color.Transparent,
                                unfocusedIndicatorColor = Color.Transparent,
                                disabledIndicatorColor = Color.Transparent,
                            ),
                        )
                    },
                )
                if (!isChannel && replyingTo == null && text.isNotBlank()) Box(Modifier.height(56.dp), contentAlignment = Alignment.Center) {
                    IconButton(onClick = {
                        quickTimes { list ->
                            if (!leavingDraft) {
                                if (list.isEmpty()) pickTimeAndSchedule() else quickChoices = list
                            }
                        }
                    }, enabled = canSend, modifier = Modifier.size(48.dp)) {
                        Icon(Icons.Filled.Schedule, contentDescription = "Send later", tint = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
                }
                Spacer(Modifier.width(8.dp))
                val showMic = text.isBlank() && !isChannel && !sending
                // 48 dp button + 4 dp above and below: centred on the 56 dp field's first line, like the clip.
                androidx.compose.animation.AnimatedContent(targetState = showMic, transitionSpec = { Motion.swap() }, label = "send", modifier = Modifier.padding(vertical = 4.dp)) { mic ->
                if (mic) {
                    RoundAction(
                        onClick = {
                            if (androidx.core.content.ContextCompat.checkSelfPermission(context, android.Manifest.permission.RECORD_AUDIO) == android.content.pm.PackageManager.PERMISSION_GRANTED) startRecording()
                            else micPermission.launch(android.Manifest.permission.RECORD_AUDIO)
                        },
                        enabled = true,
                        description = "Record a voice note",
                    ) { Icon(Icons.Filled.Mic, contentDescription = null) }
                } else {
                    RoundAction(onClick = { send() }, enabled = canSend, description = "Send message") {
                        if (sending) CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp, color = MaterialTheme.colorScheme.onPrimary)
                        else Icon(Icons.AutoMirrored.Filled.Send, contentDescription = null)
                    }
                }
                }
            }
            }
            if (length > MAX_TEXT_LENGTH - 400) {
                Text(
                    "$length / $MAX_TEXT_LENGTH",
                    style = MaterialTheme.typography.labelSmall,
                    color = if (overLimit) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.align(Alignment.End).padding(top = 4.dp),
                )
            }
        }
    }
}

/** The round primary button at the end of the composer (send, record). */
@Composable
internal fun RoundAction(onClick: () -> Unit, enabled: Boolean, description: String, content: @Composable () -> Unit) {
    val container by androidx.compose.animation.animateColorAsState(
        if (enabled) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.surfaceVariant, label = "action",
    )
    val tint by androidx.compose.animation.animateColorAsState(
        if (enabled) MaterialTheme.colorScheme.onPrimary else MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.6f), label = "actionInk",
    )
    val interaction = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = CircleShape,
        color = container,
        contentColor = tint,
        interactionSource = interaction,
        modifier = Modifier.size(48.dp).pressScale(interaction).semantics { contentDescription = description },
    ) {
        Box(contentAlignment = Alignment.Center) { content() }
    }
}

/** A soft tonal circle (a rounded square for groups) with the initials in a deeper shade of the same hue. */
@Composable
fun InitialsAvatar(name: String, size: Int, online: Boolean = false, group: Boolean = false) {
    val hue = avatarHue(name.ifBlank { "duochat" }).toFloat()
    val dark = MaterialTheme.colorScheme.background.luminance() < 0.5f
    // Quiet tonal circles: the only saturated colour in the app is the accent.
    val fill = MaterialTheme.colorScheme.surfaceContainerHighest
    val ink = MaterialTheme.colorScheme.onSurface
    val shape = if (group) RoundedCornerShape((size * 0.32f).dp) else CircleShape
    Box(contentAlignment = Alignment.BottomEnd) {
        Box(
            modifier = Modifier.size(size.dp).clip(shape).background(fill),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                initials(name), color = ink, fontSize = (size * 0.36f).sp, fontWeight = FontWeight.Bold,
                style = MaterialTheme.typography.titleMedium,
            )
        }
        if (online) {
            // A green dot with a ring in the background colour, so it reads as a badge on any avatar colour.
            Box(
                Modifier.size((size * 0.30f).coerceAtLeast(10f).dp).clip(CircleShape).background(MaterialTheme.colorScheme.background)
                    .padding((size * 0.05f).coerceAtLeast(2f).dp).clip(CircleShape).background(Online),
            )
        }
    }
}

/** The time of day in the phone's own style (12- or 24-hour, by locale). */
fun formatTime(timestamp: Long): String =
    java.text.DateFormat.getTimeInstance(java.text.DateFormat.SHORT, Locale.getDefault()).format(Date(timestamp))

fun formatDay(timestamp: Long): String {
    val zone = ZoneId.systemDefault()
    val date = Instant.ofEpochMilli(timestamp).atZone(zone).toLocalDate()
    val today = LocalDate.now(zone)
    return when (date) {
        today -> "Today"
        today.minusDays(1) -> "Yesterday"
        else -> date.format(DateTimeFormatter.ofPattern("EEE, MMM d", Locale.getDefault()))
    }
}

fun initials(name: String): String {
    val parts = name.trim().split(Regex("\\s+")).filter { it.isNotEmpty() }
    if (parts.isEmpty()) return "?"
    // By code point, not char: a name starting with an emoji would otherwise show half of it (a broken glyph).
    fun String.lead(n: Int) = substring(0, offsetByCodePoints(0, minOf(n, codePointCount(0, length))))
    if (parts.size == 1) return parts[0].lead(2).uppercase(Locale.getDefault())
    return (parts.first().lead(1) + parts.last().lead(1)).uppercase(Locale.getDefault())
}

fun avatarHue(seed: String): Int {
    var hash = 0
    for (char in seed) hash = (hash * 31 + char.code) % 360
    return hash
}

/** A picked file: its bytes, or (for a big one) a copy in the cache folder that the engine reads a piece at a time. */
internal class PickedFile(val name: String, val mime: String, val bytes: ByteArray, val file: java.io.File? = null)

/**
 * Reads a file the user picked. Up to 50 MB it is read into memory (photos are shrunk first); a bigger one is copied to the
 * cache folder (the caller removes it) and handed to the engine by its location, up to [MAX_BIG_FILE_BYTES].
 */
internal fun readPicked(
    context: android.content.Context,
    uri: Uri,
    onProgress: ((done: Long, total: Long) -> Unit)? = null,
    cancelled: () -> Boolean = { false },
): PickedFile {
    var name = "file"
    var size = -1L
    context.contentResolver.query(uri, null, null, null, null)?.use { c ->
        if (c.moveToFirst()) {
            c.getColumnIndex(OpenableColumns.DISPLAY_NAME).takeIf { it >= 0 }?.let { name = c.getString(it) ?: name }
            c.getColumnIndex(OpenableColumns.SIZE).takeIf { it >= 0 && !c.isNull(it) }?.let { size = c.getLong(it) }
        }
    }
    val type = context.contentResolver.getType(uri) ?: "application/octet-stream"
    // Photos are shrunk before sending, so a big original may be read; anything else must fit as it is.
    if (!isShrinkable(type) && size > MAX_FILE_BYTES) return copyToCache(context, uri, name, type, size, onProgress, cancelled)
    val limit = if (isShrinkable(type)) PHOTO_READ_LIMIT else MAX_FILE_BYTES.toLong()
    // A photo too big to shrink in memory goes as it is, like any big file (it was refused with "at most 50 MB").
    if (size > limit) return copyToCache(context, uri, name, type, size, onProgress, cancelled)
    val bytes = try {
        context.contentResolver.openInputStream(uri)?.use { input -> readCapped(input, size, limit) }
            ?: throw IllegalStateException("Could not open that file.")
    } catch (e: OutOfMemoryError) {
        throw IllegalStateException("This phone does not have enough free memory to send a file this big. Try a smaller one.")
    }
    // The provider gave no size, or a size that was too small, and the file turned out bigger: send it as a big file.
    if (bytes == null) return copyToCache(context, uri, name, type, size, onProgress, cancelled)
    val shrunk = if (isShrinkable(type) && bytes.size > SHRINK_ABOVE) shrinkPhoto(bytes, name) else null
    val picked = shrunk ?: PickedFile(name, type, bytes)
    if (picked.bytes.size > MAX_FILE_BYTES) throw IllegalArgumentException("Files can be at most ${formatBytes(MAX_FILE_BYTES)}.")
    return picked
}

/** Copies a big picked file into the cache folder in 1 MB steps, so it is never held in memory. */
private fun copyToCache(
    context: android.content.Context,
    uri: Uri,
    name: String,
    type: String,
    size: Long,
    onProgress: ((done: Long, total: Long) -> Unit)?,
    cancelled: () -> Boolean,
): PickedFile {
    if (size > MAX_BIG_FILE_BYTES) throw IllegalArgumentException("Files can be at most ${formatBytes(MAX_BIG_FILE_BYTES)}.")
    val dir = java.io.File(context.cacheDir, "outgoing").apply { mkdirs() }
    // The copy, and the engine's own staging copy after it, both need room.
    val need = maxOf(size, MAX_FILE_BYTES.toLong())
    if (dir.usableSpace < need + need / 8 + 64L * 1024 * 1024) {
        throw IllegalStateException("There is not enough free space on this phone to send a file this big.")
    }
    val copy = java.io.File(dir, java.util.UUID.randomUUID().toString())
    try {
        val input = context.contentResolver.openInputStream(uri) ?: throw IllegalStateException("Could not open that file.")
        input.use { src ->
            copy.outputStream().use { dst ->
                val buffer = ByteArray(1 shl 20)
                var total = 0L
                while (true) {
                    val n = src.read(buffer)
                    if (n < 0) break
                    dst.write(buffer, 0, n)
                    total += n
                    if (cancelled()) throw IllegalStateException("Cancelled.")
                    onProgress?.invoke(total, size)
                    if (total > MAX_BIG_FILE_BYTES) throw IllegalArgumentException("Files can be at most ${formatBytes(MAX_BIG_FILE_BYTES)}.")
                }
            }
        }
    } catch (e: Exception) {
        copy.delete()
        throw e
    }
    return PickedFile(name, type, ByteArray(0), copy)
}

/**
 * A file message's bytes. The message can show up a moment before its bytes are saved, so a missing file is asked for
 * again a few times (photos, videos and voice notes used to keep a spinner for good).
 */
private suspend fun loadArrivedBytes(loadFile: suspend (String) -> Pair<FileMeta, ByteArray>?, messageId: String): ByteArray? {
    for (attempt in 0 until 6) {
        withContext(Dispatchers.IO) { runCatching { loadFile(messageId)?.second }.getOrNull() }?.let { return it }
        kotlinx.coroutines.delay(600L * (attempt + 1))
    }
    return null
}

private const val PHOTO_READ_LIMIT = 48L * 1024 * 1024
/** Photos, videos and recordings up to this size show themselves; a bigger one waits to be asked for. */
private const val AUTO_PREVIEW_BYTES = 8 * 1024 * 1024
/** Longest side of a video's poster frame. */
private const val POSTER_PX = 1280
/** The biggest photo, video or recording that is loaded into memory to be shown or played. */
private const val MAX_INLINE_BYTES = 64 * 1024 * 1024
/** Files over this are not put into a backup (it holds about 50 MB of files); they still reach your other devices. */
private const val NOT_BACKED_UP_BYTES = 50 * 1024 * 1024

/** Writes a stored file to a folder, a piece at a time (the engine does it); null if it is not stored. Provided by the app. */
val LocalSaveFile = androidx.compose.runtime.staticCompositionLocalOf<(suspend (String, java.io.File) -> FileMeta?)?> { null }
private const val SHRINK_ABOVE = 1_000_000
private const val PHOTO_SIDE = 2048

private fun isShrinkable(mime: String) = mime.lowercase() in setOf("image/jpeg", "image/png", "image/webp", "image/heic", "image/heif")

/** A big photo becomes a 2048 px JPEG (upright, about 300-600 KB): it sends in a second or two and always fits. */
private fun shrinkPhoto(bytes: ByteArray, name: String): PickedFile? = runCatching {
    val bitmap = decodeUpright(bytes, PHOTO_SIDE)?.asAndroidBitmap() ?: return null
    val out = java.io.ByteArrayOutputStream()
    bitmap.compress(android.graphics.Bitmap.CompressFormat.JPEG, 85, out)
    val small = out.toByteArray()
    if (small.isEmpty() || small.size >= bytes.size) return null
    PickedFile(name.substringBeforeLast('.', name) + ".jpg", "image/jpeg", small)
}.getOrNull()

/**
 * Decodes a photo, no bigger than [maxSide] on its longest side, and turns it the way the camera meant it to be
 * seen (the EXIF orientation tag), so phone photos are not sideways.
 */
private fun decodeUpright(bytes: ByteArray, maxSide: Int): androidx.compose.ui.graphics.ImageBitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    var sample = 1
    while (bounds.outWidth / sample > maxSide || bounds.outHeight / sample > maxSide) sample *= 2
    val decoded = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, BitmapFactory.Options().apply { inSampleSize = sample }) ?: return null
    val orientation = runCatching {
        android.media.ExifInterface(java.io.ByteArrayInputStream(bytes))
            .getAttributeInt(android.media.ExifInterface.TAG_ORIENTATION, android.media.ExifInterface.ORIENTATION_NORMAL)
    }.getOrDefault(1)
    val (degrees, mirror) = com.duochat.app.data.exifTransform(orientation)
    if (degrees == 0 && !mirror) return decoded.asImageBitmap()
    val matrix = android.graphics.Matrix().apply {
        if (mirror) postScale(-1f, 1f)
        postRotate(degrees.toFloat())
    }
    return android.graphics.Bitmap.createBitmap(decoded, 0, 0, decoded.width, decoded.height, matrix, true).asImageBitmap()
}

private const val WAVE_BARS = 32

/** Bar heights by message id, so a bubble scrolled back into view does not decode its voice note again. */
private val waveformCache = java.util.concurrent.ConcurrentHashMap<String, FloatArray>()

/** The voice note playing right now, if any (weak: a released player is simply gone). */
private var nowPlaying: java.lang.ref.WeakReference<androidx.media3.exoplayer.ExoPlayer>? = null

/**
 * A voice note or audio file: play/pause, a progress bar and the time. Media3 ExoPlayer, because the platform
 * MediaPlayer rejects the WebM/Opus recordings desktop browsers make (no duration, no seek index). The decrypted
 * bytes stay in memory while the bubble is on screen.
 */
@Composable
private fun VoiceNote(messageId: String, arrived: Boolean, size: Int, color: Color, loadFile: suspend (String) -> Pair<FileMeta, ByteArray>?) {
    val context = LocalContext.current
    // Read from the encrypted database into memory and played from there: nothing decrypted is written to storage.
    var loadFailed by remember(messageId) { mutableStateOf(false) }
    var reload by remember(messageId) { mutableStateOf(0) }
    val file by produceState<ByteArray?>(null, messageId, arrived, reload) {
        value = null
        loadFailed = false
        if (!arrived) return@produceState
        value = loadArrivedBytes(loadFile, messageId)
        loadFailed = value == null
    }
    var player by remember { mutableStateOf<androidx.media3.exoplayer.ExoPlayer?>(null) }
    var isPlaying by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    var position by remember { mutableStateOf(0L) }
    var pendingSeek by remember { mutableStateOf<Float?>(null) }
    var seekable by remember { mutableStateOf(false) }
    var duration by remember { mutableStateOf(0L) }
    var speed by remember { mutableStateOf(1f) }
    // Bar heights from the real audio, decoded once per message; null (not decodable yet or at all) keeps the plain bar.
    val peaks by produceState<FloatArray?>(waveformCache[messageId], file) {
        val f = file ?: return@produceState
        if (value == null) value = WaveformDecoder.peaks(f, WAVE_BARS)?.also { waveformCache[messageId] = it }
    }
    fun clearPlayer() {
        val previous = player
        player = null
        if (nowPlaying?.get() === previous) nowPlaying = null
        previous?.release()
        isPlaying = false
        seekable = false
        pendingSeek = null
        duration = 0
        position = 0
    }
    androidx.compose.runtime.DisposableEffect(file) {
        onDispose { clearPlayer() }
    }
    // Follows the playhead every frame while playing, so the bar glides instead of stepping.
    LaunchedEffect(isPlaying) {
        while (isPlaying) {
            player?.let { p -> position = p.currentPosition; if (p.duration > 0) duration = p.duration }
            androidx.compose.runtime.withFrameMillis { }
        }
    }
    fun seek(p: androidx.media3.exoplayer.ExoPlayer, fraction: Float): Boolean {
        if (!p.isCurrentMediaItemSeekable || p.duration <= 0) return false
        val target = (fraction.coerceIn(0f, 1f).toDouble() * p.duration).toLong()
        p.seekTo(target)
        position = target
        return true
    }
    fun preparePlayer(): androidx.media3.exoplayer.ExoPlayer? {
        val f = file ?: return null
        return player ?: androidx.media3.exoplayer.ExoPlayer.Builder(context).setAudioAttributes(androidx.media3.common.AudioAttributes.DEFAULT, true).setHandleAudioBecomingNoisy(true).build().also { p ->
            var triedSeekableAudio = false
            p.addListener(object : androidx.media3.common.Player.Listener {
                override fun onIsPlayingChanged(playing: Boolean) { isPlaying = playing }
                override fun onPlaybackStateChanged(state: Int) {
                    if (state == androidx.media3.common.Player.STATE_READY) {
                        if (p.duration > 0) duration = p.duration
                        seekable = p.isCurrentMediaItemSeekable
                        pendingSeek?.let { if (seek(p, it)) pendingSeek = null }
                        if (!seekable && !triedSeekableAudio) {
                            triedSeekableAudio = true
                            scope.launch {
                                val wav = WaveformDecoder.seekableAudio(f) ?: return@launch
                                if (player !== p) return@launch
                                val at = p.currentPosition
                                p.setMediaSource(memoryMediaSource(wav), at)
                                p.prepare()
                            }
                        }
                    }
                    if (state == androidx.media3.common.Player.STATE_ENDED) { p.pause(); p.seekTo(0); position = 0 }
                }
                override fun onPlayerError(error: androidx.media3.common.PlaybackException) {
                    isPlaying = false
                    Toast.makeText(context, "This voice note can't be played", Toast.LENGTH_SHORT).show()
                    // Retrying must prepare a fresh player, not toggle a failed one.
                    scope.launch { if (player === p) clearPlayer() }
                }
            })
            p.setMediaSource(memoryMediaSource(f))
            p.setPlaybackSpeed(speed)
            player = p
            p.prepare()
        }
    }
    fun seekToFraction(fraction: Float): Boolean {
        val p = preparePlayer() ?: return false
        pendingSeek = if (seek(p, fraction)) null else fraction
        return true
    }
    fun toggle() {
        val p = preparePlayer() ?: return
        if (p.playWhenReady) p.pause() else {
            // One voice note at a time: starting this one pauses whichever was playing.
            nowPlaying?.get()?.takeIf { it !== p }?.pause()
            nowPlaying = java.lang.ref.WeakReference(p)
            p.play()
        }
    }
    val playSize = 40.dp
    val gap = 8.dp
    // A fixed, compact width: the waveform used to fill whatever room the bubble allowed, so the bubble grew to four fifths of the row.
    Column(Modifier.width(216.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Surface(
                onClick = { toggle() }, enabled = file != null, shape = CircleShape,
                color = color.copy(alpha = 0.16f), contentColor = color, modifier = Modifier.size(playSize),
            ) {
                Box(contentAlignment = Alignment.Center) {
                    if (file == null) {
                        if (!loadFailed) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = color)
                        else Icon(Icons.Filled.PlayArrow, contentDescription = null)
                    }
                    else androidx.compose.animation.AnimatedContent(targetState = isPlaying, transitionSpec = { Motion.swap() }, label = "play") { playingNow ->
                        Icon(
                            if (playingNow) Icons.Filled.Pause else Icons.Filled.PlayArrow,
                            contentDescription = if (playingNow) "Pause voice note" else "Play voice note",
                        )
                    }
                }
            }
            Spacer(Modifier.width(gap))
            val bars = peaks
            val timeline = Modifier.weight(1f).height(playSize)
                .pointerInput(file) {
                    if (file != null) detectTapGestures { point ->
                        if (this.size.width > 0) seekToFraction(point.x / this.size.width)
                    }
                }
                .semantics {
                    contentDescription = "Voice note position"
                    if (seekable && duration > 0) {
                        progressBarRangeInfo = ProgressBarRangeInfo(position.coerceIn(0, duration).toFloat(), 0f..duration.toFloat())
                        setProgress { seekToFraction(it / duration) }
                    }
                }
            Box(modifier = timeline, contentAlignment = Alignment.Center) {
                if (bars != null) {
                    androidx.compose.foundation.Canvas(Modifier.fillMaxWidth().height(24.dp)) {
                        val played = if (duration > 0) (position.toFloat() / duration).coerceIn(0f, 1f) else 0f
                        val slot = this.size.width / bars.size
                        val barWidth = slot * 0.6f
                        bars.forEachIndexed { i, v ->
                            val h = (this.size.height * v).coerceAtLeast(3.dp.toPx())
                            drawRoundRect(
                                color = if ((i + 0.5f) / bars.size <= played) color else color.copy(alpha = 0.35f),
                                topLeft = androidx.compose.ui.geometry.Offset(i * slot + (slot - barWidth) / 2, (this.size.height - h) / 2),
                                size = androidx.compose.ui.geometry.Size(barWidth, h),
                                cornerRadius = androidx.compose.ui.geometry.CornerRadius(barWidth / 2),
                            )
                        }
                    }
                } else {
                    LinearProgressIndicator(
                        progress = { if (duration > 0) (position.toFloat() / duration).coerceIn(0f, 1f) else 0f },
                        modifier = Modifier.fillMaxWidth().height(4.dp).clip(CircleShape),
                        color = color, trackColor = color.copy(alpha = 0.22f), drawStopIndicator = {},
                    )
                }
            }
            // 1x -> 1.5x -> 2x -> 1x, plain text with no background. ExoPlayer keeps the pitch when only the speed changes.
            Box(
                Modifier.defaultMinSize(minWidth = 40.dp, minHeight = 40.dp).clip(CircleShape)
                    .clickable(onClickLabel = "Change playback speed") {
                        speed = when (speed) { 1f -> 1.5f; 1.5f -> 2f; else -> 1f }
                        player?.setPlaybackSpeed(speed)
                    },
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    (if (speed == 1.5f) "1.5" else speed.toInt().toString()) + "x",
                    style = MaterialTheme.typography.labelMedium, color = color.copy(alpha = 0.85f),
                )
            }
        }
        if (loadFailed) {
            androidx.compose.material3.TextButton(onClick = { reload++ }) {
                Text("Voice note could not be loaded. Try again", color = color)
            }
        }
    }
}

/** A message's text with its web addresses underlined; tapping one asks `onOpen` (which confirms before leaving the app). */
private fun linkedText(text: String, color: androidx.compose.ui.graphics.Color, onOpen: (String) -> Unit): AnnotatedString {
    val links = findLinks(text)
    if (links.isEmpty()) return AnnotatedString(text)
    return androidx.compose.ui.text.buildAnnotatedString {
        var at = 0
        for (link in links) {
            append(text.substring(at, link.start))
            val style = androidx.compose.ui.text.TextLinkStyles(
                androidx.compose.ui.text.SpanStyle(color = color, textDecoration = androidx.compose.ui.text.style.TextDecoration.Underline),
            )
            withLink(androidx.compose.ui.text.LinkAnnotation.Clickable(link.url, style) { onOpen(link.url) }) {
                append(text.substring(link.start, link.end))
            }
            at = link.end
        }
        append(text.substring(at))
    }
}

/** New arrivals are the suffix after the newest known message, never older history or a deletion. */
internal fun arrivalSuffixStart(previous: List<String>, current: List<String>): Int =
    current.indexOfLast(previous.toHashSet()::contains) + 1
