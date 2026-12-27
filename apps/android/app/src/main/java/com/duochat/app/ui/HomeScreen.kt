package com.duochat.app.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloat
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Bluetooth
import androidx.compose.material.icons.automirrored.filled.ArrowForward
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.Groups
import androidx.compose.material.icons.filled.NotificationsOff
import androidx.compose.material.icons.filled.PersonAdd
import androidx.compose.material.icons.filled.PushPin
import androidx.compose.material.icons.filled.Podcasts
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.Badge
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.composed
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.duochat.app.data.ChatState
import com.duochat.app.data.ChatSummary
import com.duochat.app.data.LinkStatus
import com.duochat.app.data.MUTE_FOREVER
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.util.Date
import java.util.Locale

private enum class Filter(val label: String) { ALL("All"), UNREAD("Unread"), PEOPLE("People"), GROUPS("Groups") }
internal enum class ChatNetwork(val label: String) {
    ALL("All chats"), PRIVCORD("PrivCord"), BITCHAT("BitChat"), MATRIX("Matrix");

    val showsPrivCord: Boolean get() = this == ALL || this == PRIVCORD
    val showsBitChat: Boolean get() = this == ALL || this == BITCHAT
}

/** The chat list: a big title, search, an optional All/Unread/People/Groups filter, the chats, and one "New chat" button. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun HomeScreen(
    state: ChatState,
    onOpenChat: (ChatSummary) -> Unit,
    onAddFriend: () -> Unit,
    onNewGroup: () -> Unit,
    onChannels: () -> Unit,
    onOpenSettings: () -> Unit,
    onClearNotice: () -> Unit,
    onSearch: (String) -> List<com.duochat.app.engine.SearchHit> = { emptyList() },
    onPanic: (() -> Unit)? = null,
    onOpenConversation: (String) -> Unit = {},
    onRecreateGroup: (String) -> Unit = {},
    onDismissOldGroup: (String) -> Unit = {},
    whatsNew: com.duochat.app.data.WhatsNew? = null,
    onDismissWhatsNew: () -> Unit = {},
    pinned: List<String> = emptyList(),
    archived: List<String> = emptyList(),
    onTogglePin: (String) -> Unit = {},
    silentChats: List<String> = emptyList(),
    onMuteUntil: (String, Long) -> Unit = { _, _ -> },
    onMarkRead: (String) -> Unit = {},
    onSetArchived: (String, Boolean) -> Unit = { _, _ -> },
    onClearChat: (String) -> Unit = {},
    draftTool: (suspend (String, String, String) -> Result<String>)? = null,
    selectedId: String? = null,
    onNearbyBitChat: (() -> Unit)? = null,
    bitChatPeers: Map<String, String> = emptyMap(),
    onOpenBitChatPeer: (String) -> Unit = {},
    bitChatRestriction: String? = null,
    networkState: androidx.compose.runtime.MutableState<ChatNetwork> = rememberSaveable { mutableStateOf(ChatNetwork.ALL) },
) {
    var query by rememberSaveable { mutableStateOf("") }
    var filter by rememberSaveable { mutableStateOf(Filter.ALL) }
    var network by networkState
    var sheetOpen by remember { mutableStateOf(false) }
    var showArchived by rememberSaveable { mutableStateOf(false) }
    var menuChat by remember { mutableStateOf<String?>(null) }
    var confirmClear by remember { mutableStateOf<ChatSummary?>(null) }
    val searching = query.trim().length >= 2
    val hits by produceState(emptyList<com.duochat.app.engine.SearchHit>(), query, network, state.historyRevision) {
        value = if (searching && network.showsPrivCord) withContext(Dispatchers.IO) { onSearch(query) } else emptyList()
    }
    val listState = rememberLazyListState()
    val atTop by remember { derivedStateOf { listState.firstVisibleItemIndex == 0 } }
    val navBottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    // Shown when there is something to filter: people and groups both, or unread chats (or the Unread filter is the one in use,
    // so there is always a way back out of an empty list).
    val networkChats = if (network.showsPrivCord) state.chats else emptyList()
    val networkPeers = if (network.showsBitChat && bitChatRestriction == null) bitChatPeers else emptyMap()
    val showFilters = network.showsPrivCord && (
        networkChats.any { it.isGroup } && (networkChats.any { !it.isGroup } || networkPeers.isNotEmpty()) ||
            networkChats.any { it.unread > 0 } || filter != Filter.ALL
        )
    // With the chips hidden (only people, or only groups), a filter picked earlier must not hide chats with no way back.
    val active = if (showFilters) filter else Filter.ALL
    val compactFilters = LocalConfiguration.current.screenHeightDp < 460
    val networkChips: @Composable () -> Unit = {
        ChatNetwork.entries.forEach { candidate ->
            ChatFilterChip(candidate.label, network == candidate) {
                if (network != candidate) {
                    network = candidate
                    query = ""
                    filter = Filter.ALL
                    showArchived = false
                    listState.requestScrollToItem(0)
                }
            }
        }
    }
    val typeChips: @Composable () -> Unit = {
        Filter.entries.forEach { candidate ->
            ChatFilterChip(candidate.label, active == candidate) {
                filter = candidate
                listState.requestScrollToItem(0)
            }
        }
    }
    val chats = com.duochat.app.data.withPinsFirst(
        when (active) {
            Filter.ALL -> networkChats
            Filter.UNREAD -> networkChats.filter { it.unread > 0 }
            Filter.PEOPLE -> networkChats.filter { !it.isGroup }
            Filter.GROUPS -> networkChats.filter { it.isGroup }
        }.filter { (it.id in archived) == showArchived },
        pinned,
    ) { it.id }

    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        contentWindowInsets = WindowInsets(0, 0, 0, 0),
        floatingActionButton = {
            if (network.showsPrivCord && (networkChats.isNotEmpty() || networkPeers.isNotEmpty()) && !searching) {
                ExtendedFloatingActionButton(
                    onClick = { sheetOpen = true },
                    expanded = atTop,
                    icon = { Icon(Icons.Filled.Edit, contentDescription = null) },
                    text = { Text("New chat") },
                    containerColor = MaterialTheme.colorScheme.primary,
                    contentColor = MaterialTheme.colorScheme.onPrimary,
                    shape = RoundedCornerShape(20.dp),
                    modifier = Modifier.navigationBarsPadding().semantics { contentDescription = "New chat" },
                )
            }
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding).consumeWindowInsets(padding).statusBarsPadding().imePadding()) {
            Header(onOpenSettings = onOpenSettings, onPanic = onPanic)
            state.notice?.let { Notice(it, onClearNotice) }
            whatsNew?.let { n -> Notice("What's new: " + n.lines.joinToString(" \u00B7 "), onDismissWhatsNew) }
            if (compactFilters) {
                Row(
                    Modifier.fillMaxWidth().horizontalScroll(rememberScrollState())
                        .padding(horizontal = 20.dp, vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    networkChips()
                    if (showFilters && !searching) {
                        Spacer(Modifier.width(8.dp))
                        typeChips()
                    }
                }
            } else {
                Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 4.dp)) {
                    WrapRow(6.dp, networkChips)
                }
            }
            if (network == ChatNetwork.MATRIX) {
                Column(Modifier.padding(horizontal = 24.dp, vertical = 20.dp)) {
                    Text("Matrix", style = MaterialTheme.typography.titleLarge)
                    Text("Coming soon", style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                return@Column
            }
            if (network.showsPrivCord) {
                state.legacyGroups.forEach { g ->
                    OldGroup(g, onRecreate = { onRecreateGroup(g.oldId) }, onDismiss = { onDismissOldGroup(g.oldId) })
                }
                if (networkChats.isEmpty() && networkPeers.isEmpty()) {
                    EmptyHome(onAddFriend, onChannels, onNearbyBitChat.takeIf { network == ChatNetwork.ALL })
                    return@Column
                }
            }
            if (network == ChatNetwork.BITCHAT) {
                Column(Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 8.dp)) {
                    if (bitChatRestriction != null) {
                        Text(bitChatRestriction, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    } else if (onNearbyBitChat != null) {
                        OutlinedButton(onClick = onNearbyBitChat) {
                            Icon(Icons.Filled.Bluetooth, contentDescription = null, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(8.dp))
                            Text("Open Nearby BitChat")
                        }
                    }
                }
                if (networkPeers.isEmpty()) {
                    if (bitChatRestriction == null) {
                        Text("No saved BitChat chats yet", modifier = Modifier.padding(horizontal = 24.dp, vertical = 8.dp),
                            color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    return@Column
                }
            }
            val searchLabel = when (network) {
                ChatNetwork.BITCHAT -> "Search BitChat contacts"
                ChatNetwork.ALL -> "Search chats"
                else -> "Search messages"
            }
            SearchField(query, searchLabel) { query = it }
            if (searching) {
                val nativeHits = if (network.showsPrivCord) hits else emptyList()
                val matchingPeers = networkPeers.entries.filter { (id, name) ->
                    id.contains(query.trim(), ignoreCase = true) || name.contains(query.trim(), ignoreCase = true)
                }
                LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = navBottom + 24.dp)) {
                    if (nativeHits.isEmpty() && matchingPeers.isEmpty()) item {
                        Text(
                            "Nothing matches “${query.trim()}”.",
                            modifier = Modifier.padding(horizontal = 24.dp, vertical = 20.dp),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    items(matchingPeers, key = { "bitchat:${it.key}" }) { (id, name) ->
                        SavedBitChatRow(id, name) { onOpenBitChatPeer(id); query = "" }
                    }
                    items(nativeHits, key = { h -> h.messageId }) { h ->
                        Column(
                            Modifier.fillMaxWidth().clickable { onOpenConversation(h.conversationId); query = "" }
                                .padding(horizontal = 24.dp, vertical = 12.dp),
                        ) {
                            Text(
                                "${h.conversationName} · ${h.senderName}", style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            )
                            Spacer(Modifier.height(2.dp))
                            Text(h.text, maxLines = 2, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium)
                        }
                    }
                }
                return@Column
            }
            if (showFilters && !compactFilters) {
                Row(
                    Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 20.dp, vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) { typeChips() }
            }
            val introPlaying = remember { !homeIntroPlayed }
            LaunchedEffect(Unit) { homeIntroPlayed = true }
            LazyColumn(
                state = listState,
                modifier = Modifier.fillMaxSize().semantics { contentDescription = "Chat list" },
                // Room under the last chat so the floating button (and the navigation bar under it) never covers it.
                contentPadding = PaddingValues(top = 6.dp, bottom = navBottom + 96.dp),
            ) {
                val showBitChat = !showArchived && active in setOf(Filter.ALL, Filter.PEOPLE)
                if (chats.isEmpty() && active != Filter.ALL && !showArchived && !(showBitChat && networkPeers.isNotEmpty())) item {
                    Text(
                        when (active) {
                            Filter.UNREAD -> "You are all caught up."
                            Filter.PEOPLE -> "No people yet."
                            else -> "No groups yet."
                        },
                        modifier = Modifier.padding(horizontal = 24.dp, vertical = 20.dp),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                itemsIndexed(chats, key = { _, chat -> chat.id }) { index, chat ->
                    // A chat with a new message glides to the top instead of jumping there; on the first view after the
                    // app opens, the rows rise in one after another.
                    Box(
                        Modifier
                            .animateItem(
                                fadeInSpec = androidx.compose.animation.core.tween(Motion.SMALL_IN),
                                placementSpec = androidx.compose.animation.core.spring(
                                    stiffness = androidx.compose.animation.core.Spring.StiffnessMediumLow,
                                    visibilityThreshold = androidx.compose.ui.unit.IntOffset.VisibilityThreshold,
                                ),
                                fadeOutSpec = androidx.compose.animation.core.tween(Motion.SMALL_OUT),
                            )
                            .riseIn(play = introPlaying && index < 10, delayMillis = 60 + index * 40),
                    ) {
                        val isPinned = chat.id in pinned
                        val isMuted = (state.prefs.muteUntil[chat.id] ?: 0L) > System.currentTimeMillis()
                        val hasDraft by produceState(false, chat.id, state.draftRevision) {
                            val raw = draftTool?.invoke("draft", chat.id, "")?.getOrNull()
                            value = raw != null && runCatching { (org.json.JSONArray("[$raw]").opt(0) as? String)?.isNotBlank() == true }.getOrDefault(false)
                        }
                        val mentioned = chat.unread > 0 && state.messages[chat.id].orEmpty()
                            .asReversed().asSequence().filter { it.senderId != state.uid }.take(chat.unread).any { it.mentionsMe }
                        ChatRow(chat, selected = selectedId == chat.id, hasDraft = hasDraft, mentioned = mentioned, pinned = isPinned, silent = isMuted || chat.id in silentChats,
                            muted = isMuted, onLongClick = { menuChat = chat.id }) { onOpenChat(chat) }
                        DropdownMenu(expanded = menuChat == chat.id, onDismissRequest = { menuChat = null }) {
                            if (chat.id != state.uid) {
                                DropdownMenuItem(text = { Text(if (isMuted) "Unmute" else "Mute") }, onClick = {
                                    menuChat = null
                                    onMuteUntil(chat.id, if (isMuted) 0L else MUTE_FOREVER)
                                })
                            }
                            DropdownMenuItem(text = { Text(if (isPinned) "Unpin" else "Pin") }, onClick = {
                                menuChat = null
                                onTogglePin(chat.id)
                            })
                            DropdownMenuItem(text = { Text("Mark as read") }, enabled = chat.unread > 0, onClick = {
                                menuChat = null
                                onMarkRead(chat.id)
                            })
                            DropdownMenuItem(text = { Text(if (showArchived) "Unarchive" else "Archive") }, onClick = {
                                menuChat = null
                                onSetArchived(chat.id, !showArchived)
                            })
                            DropdownMenuItem(text = { Text("Delete chat history", color = MaterialTheme.colorScheme.error) }, onClick = {
                                menuChat = null
                                confirmClear = chat
                            })
                        }
                    }
                }
                if (showBitChat) {
                    items(networkPeers.entries.toList().asReversed(), key = { "bitchat:${it.key}" }) { (id, name) ->
                        SavedBitChatRow(id, name) { onOpenBitChatPeer(id) }
                    }
                }
                if (network.showsPrivCord && (archived.isNotEmpty() || showArchived)) item(key = "archived-toggle") {
                    androidx.compose.material3.TextButton(
                        onClick = { showArchived = !showArchived },
                        modifier = Modifier.padding(horizontal = 12.dp),
                    ) { Text(if (showArchived) "Back to chats" else "Archived (${archived.size})") }
                }
            }
        }
    }

    confirmClear?.let { chat ->
        AlertDialog(
            onDismissRequest = { confirmClear = null },
            title = { Text("Delete chat history?") },
            text = {
                Text(when {
                    chat.id == state.uid -> "Clear Saved messages on this phone?"
                    chat.id.startsWith("chan:") -> "Clear the messages in ${chat.title} from this phone. You'll stay in the channel."
                    chat.isGroup -> "Clear the messages in ${chat.title} from this phone. You'll stay in the group."
                    else -> "Clear the messages with ${chat.title} from this phone. You'll stay connected, and they keep their copy."
                })
            },
            confirmButton = {
                TextButton(onClick = { confirmClear = null; onClearChat(chat.id) }) {
                    Text("Delete history", color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = { TextButton(onClick = { confirmClear = null }) { Text("Cancel") } },
        )
    }

    if (sheetOpen) {
        ModalBottomSheet(onDismissRequest = { sheetOpen = false }, containerColor = MaterialTheme.colorScheme.surfaceContainer) {
            Column(Modifier.padding(bottom = 24.dp).navigationBarsPadding().verticalScroll(rememberScrollState())) {
                Text(
                    "Start something", style = MaterialTheme.typography.titleLarge,
                    modifier = Modifier.padding(start = 24.dp, end = 24.dp, bottom = 8.dp),
                )
                SheetAction(Icons.Filled.PersonAdd, "Add a friend", "Swap six-word invites or scan a QR code") { sheetOpen = false; onAddFriend() }
                SheetAction(
                    Icons.Filled.Groups, "New group",
                    if (state.contacts.isEmpty()) "Add a friend first" else "Up to 10 people, all connected directly",
                    enabled = state.contacts.isNotEmpty(),
                ) { sheetOpen = false; onNewGroup() }
                SheetAction(Icons.Filled.Podcasts, "Public channels", "Open rooms anyone with the name can read") { sheetOpen = false; onChannels() }
                onNearbyBitChat.takeIf { network == ChatNetwork.ALL }?.let { open ->
                    SheetAction(Icons.Filled.Bluetooth, "Nearby BitChat", "Private and public chat over Bluetooth") {
                        sheetOpen = false
                        open()
                    }
                }
            }
        }
    }
}

@Composable
private fun ChatFilterChip(label: String, selected: Boolean, onClick: () -> Unit) {
    FilterChip(
        selected = selected,
        onClick = onClick,
        label = { Text(label) },
        shape = CircleShape,
        border = null,
        colors = FilterChipDefaults.filterChipColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
            labelColor = MaterialTheme.colorScheme.onSurfaceVariant,
            selectedContainerColor = MaterialTheme.colorScheme.onBackground,
            selectedLabelColor = MaterialTheme.colorScheme.background,
        ),
    )
}

@Composable
private fun Header(onOpenSettings: () -> Unit, onPanic: (() -> Unit)?) {
    // Three quick taps on the title trigger the panic wipe when the person turned it on.
    var taps by remember { mutableStateOf(listOf<Long>()) }
    Row(
        Modifier.fillMaxWidth().padding(start = 24.dp, end = 12.dp, top = 12.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            "Chats",
            style = MaterialTheme.typography.headlineLarge,
            modifier = Modifier.weight(1f).clickable(enabled = onPanic != null, indication = null, interactionSource = null) {
                val now = System.currentTimeMillis()
                taps = (taps + now).filter { now - it < 1500 }
                if (taps.size >= 3) { taps = emptyList(); onPanic?.invoke() }
            },
        )
        IconButton(onClick = onOpenSettings) {
            Icon(Icons.Outlined.Settings, contentDescription = "Settings", tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
private fun Notice(text: String, onClear: () -> Unit) {
    Surface(
        color = MaterialTheme.colorScheme.primaryContainer,
        contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
        shape = MaterialTheme.shapes.medium,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp),
    ) {
        Row(Modifier.padding(start = 16.dp, end = 4.dp, top = 4.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(text, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f).padding(vertical = 8.dp))
            IconButton(onClick = onClear) { Icon(Icons.Filled.Close, contentDescription = "Dismiss", modifier = Modifier.size(18.dp)) }
        }
    }
}

/** A group from before the protocol update: make it again in one tap (same name, its friends, its messages). */
@Composable
private fun OldGroup(g: com.duochat.app.data.LegacyGroup, onRecreate: () -> Unit, onDismiss: () -> Unit) {
    Surface(
        color = MaterialTheme.colorScheme.secondaryContainer,
        contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
        shape = MaterialTheme.shapes.medium,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp),
    ) {
        Column(Modifier.padding(start = 16.dp, end = 8.dp, top = 12.dp, bottom = 4.dp)) {
            Text("\u201c${g.name}\u201d needs to be made again", style = MaterialTheme.typography.titleSmall)
            val who = when {
                g.memberNames.isEmpty() -> "None of its members are your friends any more."
                else -> "With ${g.memberNames.joinToString(", ")}" +
                    (if (g.missing > 0) " (${g.missing} other${if (g.missing == 1) "" else "s"} who ${if (g.missing == 1) "isn't a friend" else "aren't friends"} can be added later)" else "") +
                    ". Its messages come along."
            }
            Text(
                "After the security update, groups from before it have to be made again. $who",
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.padding(top = 4.dp),
            )
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                TextButton(onClick = onDismiss) { Text("Dismiss") }
                if (g.memberNames.isNotEmpty()) TextButton(onClick = onRecreate) { Text("Make it again") }
            }
        }
    }
}

@Composable
private fun SearchField(query: String, label: String, onChange: (String) -> Unit) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = CircleShape,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp).heightIn(min = 48.dp),
    ) {
        Row(Modifier.padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Filled.Search, contentDescription = null, tint = muted, modifier = Modifier.size(20.dp))
            Spacer(Modifier.width(12.dp))
            Box(Modifier.weight(1f).padding(vertical = 13.dp)) {
                if (query.isEmpty()) Text(label, color = muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
                BasicTextField(
                    value = query, onValueChange = onChange, singleLine = true,
                    textStyle = MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface),
                    cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            if (query.isNotEmpty()) IconButton(onClick = { onChange("") }) {
                Icon(Icons.Filled.Close, contentDescription = "Clear search", tint = muted, modifier = Modifier.size(20.dp))
            }
            else Spacer(Modifier.size(12.dp))
        }
    }
}

/** Two friends, one private line, and a message travelling along it (the same picture as on the desktop app). */
@Composable
private fun DuoLink() {
    val transition = androidx.compose.animation.core.rememberInfiniteTransition(label = "duo")
    val travel by transition.animateFloat(
        0f, 1f,
        androidx.compose.animation.core.infiniteRepeatable(
            androidx.compose.animation.core.tween(2600, easing = androidx.compose.animation.core.FastOutSlowInEasing),
        ),
        label = "travel",
    )
    val breatheA by transition.animateFloat(
        1f, 1.06f,
        androidx.compose.animation.core.infiniteRepeatable(
            androidx.compose.animation.core.tween(2000), androidx.compose.animation.core.RepeatMode.Reverse,
        ),
        label = "a",
    )
    val breatheB by transition.animateFloat(
        1.06f, 1f,
        androidx.compose.animation.core.infiniteRepeatable(
            androidx.compose.animation.core.tween(2000), androidx.compose.animation.core.RepeatMode.Reverse,
        ),
        label = "b",
    )
    val left = MaterialTheme.colorScheme.primary
    val right = MaterialTheme.colorScheme.tertiary
    val line = MaterialTheme.colorScheme.outline
    val dot = MaterialTheme.colorScheme.onSurface
    androidx.compose.foundation.Canvas(Modifier.size(width = 240.dp, height = 96.dp)) {
        // The desktop drawing is 160 x 64: circles r16 at x 36 and 124, line 44 to 116, dot rides the line.
        val k = size.width / 160f
        val cy = size.height / 2
        fun x(v: Float) = v * k
        drawLine(
            line, androidx.compose.ui.geometry.Offset(x(44f), cy), androidx.compose.ui.geometry.Offset(x(116f), cy),
            strokeWidth = 2.dp.toPx(), cap = androidx.compose.ui.graphics.StrokeCap.Round,
            pathEffect = androidx.compose.ui.graphics.PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 6.dp.toPx())),
        )
        drawCircle(left, radius = x(16f) * breatheA, center = androidx.compose.ui.geometry.Offset(x(36f), cy))
        drawCircle(right, radius = x(16f) * breatheB, center = androidx.compose.ui.geometry.Offset(x(124f), cy))
        val fade = when {
            travel < 0.15f -> travel / 0.15f
            travel > 0.85f -> (1f - travel) / 0.15f
            else -> 1f
        }
        drawCircle(
            dot.copy(alpha = 0.9f * fade), radius = x(3.5f),
            center = androidx.compose.ui.geometry.Offset(x(44f + 72f * travel), cy),
        )
    }
}

@Composable
private fun EmptyHome(onAddFriend: () -> Unit, onChannels: () -> Unit, onNearbyBitChat: (() -> Unit)?) {
    Column(
        Modifier.fillMaxSize().padding(horizontal = 32.dp).navigationBarsPadding().verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        DuoLink()
        Spacer(Modifier.height(28.dp))
        Text("Your first conversation", style = MaterialTheme.typography.headlineSmall, textAlign = TextAlign.Center)
        Spacer(Modifier.height(10.dp))
        Text(
            "Swap invite codes with a friend in person or by message. Your chats go phone to phone; no server keeps them.",
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(28.dp))
        Button(
            onClick = onAddFriend,
            modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
            shape = RoundedCornerShape(16.dp),
        ) {
            Icon(Icons.Filled.PersonAdd, contentDescription = null, modifier = Modifier.size(18.dp))
            Spacer(Modifier.width(10.dp))
            Text("Add a friend")
        }
        Spacer(Modifier.height(4.dp))
        TextButton(onClick = onChannels, modifier = Modifier.heightIn(min = 48.dp)) { Text("Browse public channels") }
        onNearbyBitChat?.let { open ->
            TextButton(onClick = open, modifier = Modifier.heightIn(min = 48.dp)) { Text("Nearby BitChat") }
        }
    }
}

@Composable
private fun SheetAction(icon: ImageVector, title: String, detail: String, enabled: Boolean = true, onClick: () -> Unit) {
    val alpha = if (enabled) 1f else 0.45f
    Row(
        Modifier.fillMaxWidth().clickable(enabled = enabled, onClick = onClick).padding(horizontal = 24.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Surface(shape = RoundedCornerShape(14.dp), color = MaterialTheme.colorScheme.surfaceContainerHigh.copy(alpha = alpha), modifier = Modifier.size(48.dp)) {
            Box(contentAlignment = Alignment.Center) {
                Icon(icon, contentDescription = null, tint = MaterialTheme.colorScheme.onSurface.copy(alpha = alpha))
            }
        }
        Spacer(Modifier.width(16.dp))
        Column(Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.onSurface.copy(alpha = alpha))
            Text(detail, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = alpha))
        }
        Icon(
            Icons.AutoMirrored.Filled.ArrowForward, contentDescription = null, modifier = Modifier.size(18.dp),
            tint = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = alpha * 0.7f),
        )
    }
}

@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
private fun ChatRow(chat: ChatSummary, selected: Boolean, hasDraft: Boolean, mentioned: Boolean, pinned: Boolean, silent: Boolean, muted: Boolean, onLongClick: () -> Unit, onClick: () -> Unit) {
    val unread = chat.unread > 0
    Row(
        modifier = Modifier.background(if (selected) MaterialTheme.colorScheme.secondaryContainer else androidx.compose.ui.graphics.Color.Transparent).fillMaxWidth()
            .combinedClickable(onClick = onClick, onLongClickLabel = "Chat options", onLongClick = onLongClick)
            .padding(horizontal = 20.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        InitialsAvatar(name = chat.title, size = 54, online = chat.link == LinkStatus.CONNECTED, group = chat.isGroup)
        Spacer(Modifier.width(14.dp))
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    chat.title, style = MaterialTheme.typography.titleMedium,
                    fontWeight = if (unread) FontWeight.Bold else FontWeight.SemiBold,
                    maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f),
                )
                if (silent) {
                    Spacer(Modifier.width(6.dp))
                    androidx.compose.material3.Icon(
                        Icons.Filled.NotificationsOff, contentDescription = if (muted) "Muted" else "Silent notifications",
                        tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(14.dp),
                    )
                }
                if (pinned) {
                    Spacer(Modifier.width(6.dp))
                    androidx.compose.material3.Icon(
                        androidx.compose.material.icons.Icons.Filled.PushPin, contentDescription = "Pinned",
                        tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(14.dp),
                    )
                }
                if (chat.lastAt > 0 && chat.lastText != null) {
                    Spacer(Modifier.width(8.dp))
                    Text(
                        formatListItemTime(chat.lastAt), style = MaterialTheme.typography.labelMedium,
                        fontWeight = if (unread) FontWeight.Bold else FontWeight.Medium,
                        color = if (unread) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            Spacer(Modifier.height(3.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (mentioned || hasDraft) {
                    Text(
                        listOfNotNull(if (mentioned) "@" else null, if (hasDraft) "Draft" else null).joinToString(" "),
                        color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.labelLarge,
                    )
                    Spacer(Modifier.width(6.dp))
                }
                Text(
                    chat.lastText ?: chat.subtitle,
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (unread) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f),
                )
                AnimatedVisibility(unread) {
                    Badge(
                        containerColor = MaterialTheme.colorScheme.tertiary,
                        contentColor = MaterialTheme.colorScheme.onTertiary,
                        modifier = Modifier.padding(start = 8.dp).defaultMinSize(minWidth = 22.dp, minHeight = 22.dp),
                    ) {
                        Text(if (chat.unread > 99) "99+" else "${chat.unread}", style = MaterialTheme.typography.labelMedium)
                    }
                }
            }
        }
    }
}

@Composable
private fun SavedBitChatRow(id: String, nickname: String, onClick: () -> Unit) {
    val title = nickname.ifBlank { "BitChat peer" }
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 20.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        InitialsAvatar(name = title, size = 54)
        Spacer(Modifier.width(14.dp))
        Column(Modifier.weight(1f)) {
            Text(
                title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            Spacer(Modifier.height(3.dp))
            Text(id, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        Icon(
            Icons.Filled.Bluetooth, contentDescription = "BitChat contact",
            tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(start = 8.dp).size(20.dp),
        )
    }
}

/** Chat-list time: the time today, "Yesterday", the weekday within a week, otherwise the date (all in the phone's style). */
fun formatListItemTime(epochMs: Long): String {
    val zone = java.time.ZoneId.systemDefault()
    val then = java.time.Instant.ofEpochMilli(epochMs).atZone(zone)
    val today = java.time.LocalDate.now(zone)
    val day = then.toLocalDate()
    return when {
        day == today -> java.text.DateFormat.getTimeInstance(java.text.DateFormat.SHORT, Locale.getDefault()).format(Date(epochMs))
        day == today.minusDays(1) -> "Yesterday"
        day.isAfter(today.minusDays(7)) -> then.format(java.time.format.DateTimeFormatter.ofPattern("EEE", Locale.getDefault()))
        day.year == today.year -> then.format(java.time.format.DateTimeFormatter.ofPattern("MMM d", Locale.getDefault()))
        else -> then.format(java.time.format.DateTimeFormatter.ofPattern("MMM d, yyyy", Locale.getDefault()))
    }
}

/** The staggered entrance plays once per launch, not every time you come back from a chat. */
private var homeIntroPlayed = false

/** Rises a little and fades in after [delayMillis]; used for the rows on the first view after opening. */
private fun Modifier.riseIn(play: Boolean, delayMillis: Int): Modifier = if (!play) this else composed {
    val p = remember { androidx.compose.animation.core.Animatable(0f) }
    LaunchedEffect(Unit) {
        kotlinx.coroutines.delay(delayMillis.toLong())
        p.animateTo(1f, Motion.settle())
    }
    graphicsLayer {
        alpha = p.value.coerceIn(0f, 1f)
        translationY = (1f - p.value) * 18.dp.toPx()
    }
}
