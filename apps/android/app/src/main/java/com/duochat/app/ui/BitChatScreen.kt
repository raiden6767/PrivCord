package com.duochat.app.ui

import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Badge
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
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
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import com.duochat.app.ble.AndroidBleEnvironment
import com.duochat.app.ble.BleAvailability
import com.duochat.app.ble.BlePermissions
import com.duochat.app.rustcore.BitChatKeyStore
import com.duochat.app.rustcore.BitChatNearby
import com.duochat.app.rustcore.BitChatSavedPeers
import com.duochat.app.rustcore.bitChatName
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.util.UUID
import uniffi.privcord_ffi.BitChatGroup
import uniffi.privcord_ffi.BitChatGroupInvite
import uniffi.privcord_ffi.BitChatGroupMember
import uniffi.privcord_ffi.BitChatGroupMembership

private const val HISTORY_LIMIT = 100

private sealed interface NearbyThread {
    data object Public : NearbyThread
    data class Private(val address: String) : NearbyThread
    data class Group(val id: String) : NearbyThread
}

private data class NearbyLine(
    val id: String,
    val address: String?,
    val text: String,
    val time: Long,
    val own: Boolean = false,
    val delivered: Boolean = false,
    val senderName: String? = null,
    val sentToBluetooth: Boolean = false,
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun BitChatScreen(
    allowed: () -> Boolean,
    displayName: String,
    initialPeer: String? = null,
    restriction: String?,
    onOpenSettings: () -> Unit,
    onBack: () -> Unit,
) {
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val lifecycleState by lifecycle.currentStateAsState()
    val currentAllowed by rememberUpdatedState(allowed)
    val scope = rememberCoroutineScope()
    val store = remember(context) { BitChatSavedPeers(context.applicationContext) }
    val nickname = bitChatName(displayName).ifBlank { "Anonymous" }
    var groups by remember { mutableStateOf(emptyList<BitChatGroup>()) }
    var invites by remember { mutableStateOf(emptyList<BitChatGroupInvite>()) }
    var groupMessages by remember { mutableStateOf(emptyList<NearbyLine>()) }
    var groupLink by remember { mutableStateOf(false) }
    var invitePrompt by remember { mutableStateOf<BitChatGroupInvite?>(null) }
    var acceptingInvite by remember { mutableStateOf(false) }
    var creatingGroup by remember { mutableStateOf(false) }
    var showNewGroup by remember { mutableStateOf(false) }
    var groupInviteTargets by remember { mutableStateOf(emptyList<String>()) }
    var groupNotice by remember { mutableStateOf<String?>(null) }
    var membership by remember { mutableStateOf<BitChatGroupMembership?>(null) }
    var manageGroup by remember { mutableStateOf(false) }
    var editingMembers by remember { mutableStateOf(false) }
    var membershipError by remember { mutableStateOf<String?>(null) }
    var savedPeers by remember { mutableStateOf(emptyMap<String, String>()) }
    var join by remember { mutableStateOf(false) }
    var room by remember { mutableStateOf<BitChatNearby?>(null) }
    var publicMessages by remember { mutableStateOf(emptyList<NearbyLine>()) }
    var privateMessages by remember { mutableStateOf(emptyList<NearbyLine>()) }
    var onlinePeers by remember { mutableStateOf(emptySet<String>()) }
    var unreadPeers by remember { mutableStateOf(emptySet<String>()) }
    var peerNames by remember { mutableStateOf(emptyMap<String, String>()) }
    var thread by remember(initialPeer) { mutableStateOf<NearbyThread?>(initialPeer?.let { NearbyThread.Private(it) }) }
    var draft by remember(thread) { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    val visible = lifecycleState.isAtLeast(Lifecycle.State.STARTED)
    val permitted = allowed()

    fun openThread(next: NearbyThread?) {
        error = null
        groupNotice = null
        groupInviteTargets = emptyList()
        membership = null
        manageGroup = false
        membershipError = null
        thread = next
        if (next is NearbyThread.Private) unreadPeers = unreadPeers - next.address
    }

    fun leaveThread() {
        if ((thread as? NearbyThread.Private)?.address == initialPeer && initialPeer != null) onBack()
        else openThread(null)
    }

    BackHandler(enabled = permitted && thread != null) { leaveThread() }
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
        if (BlePermissions.granted(context) && currentAllowed()) join = true
        else error = "Allow Nearby devices to discover BitChat peers."
    }
    fun joinRoom() {
        error = null
        when (AndroidBleEnvironment(context).availability()) {
            BleAvailability.NEEDS_PERMISSION -> permission.launch(BlePermissions.required())
            BleAvailability.ADAPTER_OFF -> error = "Turn on Bluetooth to find nearby peers."
            BleAvailability.UNSUPPORTED -> error = "This device does not support Bluetooth LE."
            BleAvailability.READY -> join = true
        }
    }

    suspend fun savePeers(peers: Map<String, String>) {
        val saved = withContext(NonCancellable + Dispatchers.IO) { store.remember(peers) }
        if (saved != null) savedPeers = saved
        else error = "Could not save these BitChat peers."
    }

    LaunchedEffect(visible, permitted) {
        if (!visible || !permitted) {
            join = false
            if (!permitted) {
                savedPeers = emptyMap()
                groups = emptyList()
            }
            return@LaunchedEffect
        }
        savedPeers = withContext(Dispatchers.IO) { store.load() }
        val savedGroups = withContext(Dispatchers.IO) {
            try {
                BitChatKeyStore.savedGroups(context.applicationContext, nickname)
            } catch (_: Exception) {
                null
            }
        }
        if (!currentAllowed()) return@LaunchedEffect
        if (room == null) groups = savedGroups.orEmpty()
        if (savedGroups == null) error = "Saved BitChat groups could not be read."

        if (currentAllowed() && savedPeers.isNotEmpty() &&
            AndroidBleEnvironment(context).availability() == BleAvailability.READY
        ) join = true
    }
    LaunchedEffect(join, visible, permitted, nickname) {
        if (!join || !visible || !permitted) return@LaunchedEffect
        var opened: BitChatNearby? = null
        try {
            // Retain ownership through cancellation so a session opened during screen exit always closes.
            withContext(NonCancellable + Dispatchers.IO) {
                val session = BitChatKeyStore.open(context.applicationContext, nickname)
                opened = BitChatNearby(context.applicationContext, session) {
                    currentAllowed() && lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
                }
            }
            val nearby = checkNotNull(opened)
            if (!currentAllowed() || !lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) return@LaunchedEffect
            nearby.start()
            room = nearby
            while (true) {
                val update = nearby.poll()
                onlinePeers = update.peers.mapTo(mutableSetOf()) { it.address }
                val visibleNames = update.peers.associate { peer ->
                    peer.address to bitChatName(peer.nickname)
                }
                val addresses = onlinePeers + savedPeers.keys + privateMessages.mapNotNull { it.address }
                peerNames = peerNames.filterKeys { it in addresses } + visibleNames.filterValues { it.isNotEmpty() }
                val (direct, public) = update.messages.partition { it.isPrivate }
                if (public.isNotEmpty()) {
                    publicMessages = (publicMessages + public.map {
                        NearbyLine(it.id, it.sender, it.text, it.receivedAtMs.toLong())
                    }).distinctBy { it.id }.takeLast(HISTORY_LIMIT)
                }
                if (direct.isNotEmpty()) {
                    savePeers(direct.associate { it.sender to peerNames[it.sender].orEmpty() })
                    val openAddress = (thread as? NearbyThread.Private)?.address
                    unreadPeers = unreadPeers + direct.filter { it.sender != openAddress }.map { it.sender }
                    privateMessages = (privateMessages + direct.map {
                        NearbyLine(it.id, it.sender, it.text, it.receivedAtMs.toLong())
                    }).distinctBy { it.id }.takeLast(HISTORY_LIMIT)
                    unreadPeers = unreadPeers.intersect(privateMessages.mapNotNull { it.address }.toSet())
                }
                invites = update.invites
                val oldGroup = (thread as? NearbyThread.Group)?.id
                groupInviteTargets = oldGroup?.let(nearby::inviteTargets).orEmpty()
                membership = oldGroup?.let(nearby::groupMembership)
                groups = update.groups
                groupLink = nearby.canSendGroup() && !update.groupStoragePending
                if (update.groupStoragePending && thread is NearbyThread.Group) {
                    error = "BitChat group storage is unavailable. Retrying…"
                } else if (error == "BitChat group storage is unavailable. Retrying…") {
                    error = null
                }
                val activeGroupIds = groups.mapTo(mutableSetOf()) { it.id }
                groupMessages = (groupMessages.filter { it.address?.let(activeGroupIds::contains) == true } +
                    update.groupMessages.map {
                        NearbyLine(it.id, it.groupId, it.text, it.sentAtMs.toLong(),
                            senderName = bitChatName(it.nickname).ifBlank { "Group member" })
                    }).distinctBy { it.id }.takeLast(HISTORY_LIMIT)
                if (oldGroup != null && oldGroup !in activeGroupIds) {
                    openThread(null)
                    error = "Your access to this BitChat group ended."
                }
                if (update.receipts.isNotEmpty()) {
                    val delivered = update.receipts.mapTo(mutableSetOf()) { it.peer to it.messageId }
                    privateMessages = privateMessages.map { line ->
                        val acknowledged = line.address?.let { (it to line.id) in delivered } == true
                        if (line.own && acknowledged) line.copy(delivered = true) else line
                    }
                }
                if (update.privateWriteFailed) {
                    error = "A private Bluetooth packet could not be sent. Check the connection and try again."
                }
                delay(200)
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            error = "BitChat could not run. Check Bluetooth and try again."
            join = false
        } finally {
            room = null
            opened?.stop()
            publicMessages = emptyList()
            privateMessages = emptyList()
            groupMessages = emptyList()
            groupLink = false
            invites = emptyList()
            invitePrompt = null
            onlinePeers = emptySet()
            peerNames = emptyMap()
            unreadPeers = emptySet()
            if (!currentAllowed() || thread == NearbyThread.Public) thread = null
        }
    }

    val current = thread.takeIf { permitted && (room != null || it is NearbyThread.Private || it is NearbyThread.Group) }
    val group = (current as? NearbyThread.Group)?.let { selected -> groups.firstOrNull { it.id == selected.id } }
    val peer = (current as? NearbyThread.Private)?.address
    val online = when (current) {
        is NearbyThread.Group -> groupLink && group != null
        is NearbyThread.Private -> current.address in onlinePeers
        else -> onlinePeers.isNotEmpty()
    }
    val title = when (current) {
        null -> "Nearby BitChat"
        NearbyThread.Public -> "Public room"
        is NearbyThread.Group -> group?.let { bitChatName(it.name) }?.ifBlank { "BitChat group" } ?: "BitChat group"
        is NearbyThread.Private -> peerNames[current.address] ?: savedPeers[current.address]?.takeIf { it.isNotBlank() } ?: current.address
    }
    val subtitle = when (current) {
        null -> null
        NearbyThread.Public -> "Public · Bluetooth"
        is NearbyThread.Group -> if (online) "Encrypted group · Bluetooth" else "Encrypted group · Offline"
        is NearbyThread.Private -> if (online) "Private · Bluetooth" else "Private · Peer offline"
    }
    fun editGroup(action: suspend (BitChatNearby, String) -> Unit) {
        val nearby = room ?: return
        val id = (current as? NearbyThread.Group)?.id ?: return
        editingMembers = true
        membershipError = null
        scope.launch {
            try {
                action(nearby, id)
                if (room === nearby && (thread as? NearbyThread.Group)?.id == id) {
                    membership = nearby.groupMembership(id)
                    groupNotice = "Membership saved. Nearby peers will receive the update over Bluetooth."
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                membershipError = "Could not change membership. Check the connection and try again."
            } finally {
                editingMembers = false
            }
        }
    }

    if (permitted && manageGroup && room != null) membership?.let { details ->
        BitChatManageGroupDialog(
            membership = details,
            names = peerNames,
            saving = editingMembers,
            error = membershipError,
            onDismiss = { manageGroup = false },
            onAdd = { peer -> editGroup { nearby, id -> nearby.addGroupMember(id, peer) } },
            onRemove = { fingerprint -> editGroup { nearby, id -> nearby.removeGroupMember(id, fingerprint) } },
        )
    }
    if (permitted && showNewGroup && room != null) {
        BitChatCreateGroupDialog(
            peers = onlinePeers.associateWith { peerNames[it] ?: it },
            creating = creatingGroup,
            onDismiss = { showNewGroup = false },
            onCreate = create@{ name, peers ->
                val nearby = room ?: return@create
                creatingGroup = true
                scope.launch {
                    try {
                        val id = nearby.createGroup(name, peers)
                        if (room === nearby && currentAllowed()) {
                            showNewGroup = false
                            openThread(NearbyThread.Group(id))
                            val queued = nearby.queueGroupInvites(id, peers)
                            if (peers.isNotEmpty()) {
                                groupNotice = "Invitations queued for $queued of ${peers.size} peers."
                            }
                        }
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        showNewGroup = false
                        error = "Could not create the group. Check that the selected peers are still nearby."
                    } finally {
                        creatingGroup = false
                    }
                }
            },
        )
    }
    if (permitted) invitePrompt?.let { invite ->
        val inviter = peerNames[invite.inviter]?.takeIf(String::isNotBlank) ?: invite.inviter
        BitChatInviteDialog(
            invite = invite,
            inviter = inviter,
            accepting = acceptingInvite,
            current = invites.any { it.token == invite.token },
            onDismiss = { invitePrompt = null },
            onAccept = accept@{
                val nearby = room ?: return@accept
                acceptingInvite = true
                scope.launch {
                    try {
                        if (nearby.acceptGroup(invite)) {
                            groups = (groups + invite.group).distinctBy { it.id }
                            invitePrompt = null
                            openThread(NearbyThread.Group(invite.group.id))
                        } else {
                            invitePrompt = null
                            error = "This BitChat invitation is no longer available."
                        }
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        invitePrompt = null
                        error = "Could not accept the BitChat invitation. Check Bluetooth and storage."
                    } finally {
                        acceptingInvite = false
                    }
                }
            },
        )
    }
    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        topBar = {
            TopAppBar(
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.background),
                navigationIcon = {
                    IconButton(onClick = { if (current == null) onBack() else leaveThread() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
                title = {
                    Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                        if (current != null) InitialsAvatar(title, 40, online = online, group = peer == null)
                        Column {
                            Text(title, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            subtitle?.let {
                                Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                        }
                    }
                },
            )
        },
    ) { padding ->
        val body = Modifier.fillMaxSize().padding(padding).consumeWindowInsets(padding).imePadding()
        when {
            !permitted -> Column(
                body.padding(horizontal = 20.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(restriction ?: "Nearby BitChat is unavailable.")
                Button(onClick = onOpenSettings) { Text("Open settings") }
            }
            current == null -> {
                val addresses = (onlinePeers + savedPeers.keys + privateMessages.mapNotNull { it.address }).sortedWith(
                    compareBy<String> { it !in onlinePeers }.thenBy { peerNames[it] ?: savedPeers[it] ?: it }.thenBy { it },
                )
                LazyColumn(body) {
                    item {
                        if (room != null) {
                            NearbyRow("Public room", "Anyone nearby can read this room", onlinePeers.isNotEmpty(), group = true) {
                                openThread(NearbyThread.Public)
                            }
                        } else {
                            Column(Modifier.padding(horizontal = 20.dp, vertical = 12.dp)) {
                                Text("Find people using BitChat nearby. Keep this screen open to stay connected.")
                                Button(enabled = !join && visible, onClick = ::joinRoom) {
                                    Text(if (join) "Starting Bluetooth…" else "Join nearby room")
                                }
                            }
                        }
                        HorizontalDivider()
                        Text(
                            "Private messages", style = MaterialTheme.typography.titleSmall,
                            modifier = Modifier.padding(start = 20.dp, top = 16.dp, bottom = 6.dp),
                        )
                        if (addresses.isEmpty()) {
                            Text(
                                if (room == null) "Private conversations you start will appear here." else "Looking for nearby BitChat peers…",
                                modifier = Modifier.padding(horizontal = 20.dp, vertical = 10.dp),
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        error?.let { Text(it, Modifier.padding(horizontal = 20.dp), color = MaterialTheme.colorScheme.error) }
                    }
                    items(addresses, key = { it }) { address ->
                        val nearby = address in onlinePeers
                        val detail = if (nearby) address else "$address · Offline"
                        NearbyRow(peerNames[address] ?: savedPeers[address]?.takeIf { it.isNotBlank() } ?: "BitChat peer", detail, nearby, unread = address in unreadPeers) {
                            openThread(NearbyThread.Private(address))
                        }
                    }
                    if (room != null || invites.isNotEmpty() || groups.isNotEmpty()) {
                        item {
                            HorizontalDivider()
                            Text("Private groups", style = MaterialTheme.typography.titleSmall,
                                modifier = Modifier.padding(start = 20.dp, top = 16.dp, bottom = 6.dp))
                            if (room != null) {
                                TextButton(onClick = { showNewGroup = true }, modifier = Modifier.padding(horizontal = 12.dp)) {
                                    Text("New BitChat group")
                                }
                            }
                        }
                        items(invites, key = { "invite-${it.group.id}" }) { invite ->
                            NearbyRow(bitChatName(invite.group.name).ifBlank { "BitChat group" },
                                "Group invitation", true, group = true) { invitePrompt = invite }
                        }
                        items(groups, key = { "group-${it.id}" }) { saved ->
                            NearbyRow(bitChatName(saved.name).ifBlank { "BitChat group" },
                                "${saved.memberCount} members · Encrypted", groupLink, group = true) {
                                openThread(NearbyThread.Group(saved.id))
                            }
                        }
                    }
                }
            }
            else -> {
                val groupId = (current as? NearbyThread.Group)?.id
                val messages = when {
                    groupId != null -> groupMessages.filter { it.address == groupId }
                    peer != null -> privateMessages.filter { it.address == peer }
                    else -> publicMessages
                }
                val limit = when {
                    groupId != null -> 512
                    peer != null -> 80
                    else -> 99
                }
                Column(body) {
                    Text(
                        when {
                            groupId != null -> "${group?.memberCount ?: 0u} members"
                            peer != null -> "Peer ID  $peer"
                            else -> "Anyone nearby can read messages here."
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
                    )
                    if (groupId != null && membership != null && room != null) {
                        TextButton(onClick = {
                            membershipError = null
                            manageGroup = true
                        }, modifier = Modifier.padding(horizontal = 12.dp)) { Text("Manage members") }
                    }
                    if (groupId != null && groupInviteTargets.isNotEmpty()) {
                        TextButton(onClick = {
                            val queued = room?.queueGroupInvites(groupId, groupInviteTargets) ?: 0
                            groupNotice = "Invitations queued for $queued of ${groupInviteTargets.size} peers."
                        }, modifier = Modifier.padding(horizontal = 12.dp)) { Text("Resend invitations") }
                    }
                    groupNotice?.takeIf { groupId != null }?.let {
                        Text(it, Modifier.padding(horizontal = 20.dp), style = MaterialTheme.typography.bodySmall)
                    }
                    if ((peer != null || groupId != null) && room == null) {
                        Button(enabled = !join && visible, onClick = ::joinRoom, modifier = Modifier.padding(horizontal = 20.dp)) {
                            Text(if (join) "Starting Bluetooth…" else "Join nearby room")
                        }
                    }
                    LazyColumn(
                        Modifier.weight(1f).fillMaxWidth(),
                        reverseLayout = true,
                        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 10.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        items(messages.asReversed(), key = { it.id }) { line ->
                            NearbyBubble(line, when {
                                groupId != null -> line.senderName
                                peer == null -> line.address?.let { peerNames[it] ?: it }
                                else -> null
                            })
                        }
                    }
                    error?.let {
                        Text(
                            it, modifier = Modifier.padding(horizontal = 20.dp, vertical = 4.dp),
                            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error,
                        )
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        DuoTextField(
                            value = draft,
                            onValueChange = {
                                if (it.encodeToByteArray().size <= limit) {
                                    draft = it
                                    error = null
                                } else {
                                    error = "This message is limited to $limit bytes."
                                }
                            },
                            label = { Text(if (groupId != null) "Group message" else if (peer == null) "Public message" else "Private message") },
                            modifier = Modifier.weight(1f),
                            maxLines = 3,
                        )
                        RoundAction(
                            enabled = online && draft.isNotBlank(),
                            description = if (groupId != null) "Send group message" else if (peer == null) "Send publicly" else "Send privately",
                            onClick = {
                                val text = draft
                                val acceptedId = runCatching {
                                    if (groupId != null) {
                                        room?.sendGroup(groupId, text)
                                    } else if (peer != null) {
                                        room?.sendPrivate(peer, text)
                                    } else {
                                        UUID.randomUUID().toString().takeIf { room?.sendPublic(text) == true }
                                    }
                                }.getOrNull()
                                if (acceptedId != null) {
                                    val line = NearbyLine(
                                        acceptedId, groupId ?: peer, text, System.currentTimeMillis(),
                                        own = true, sentToBluetooth = groupId != null,
                                    )
                                    if (groupId != null) groupMessages = (groupMessages + line).takeLast(HISTORY_LIMIT)
                                    else if (peer == null) publicMessages = (publicMessages + line).takeLast(HISTORY_LIMIT)
                                    else {
                                        privateMessages = (privateMessages + line).takeLast(HISTORY_LIMIT)
                                        if (peer != null) {
                                            val name = peerNames[peer].orEmpty()
                                            scope.launch(start = CoroutineStart.UNDISPATCHED) { savePeers(mapOf(peer to name)) }
                                        }
                                    }
                                    draft = ""
                                    error = null
                                } else {
                                    error = "The message could not be queued. Check the Bluetooth connection."
                                }
                            },
                        ) { Icon(Icons.AutoMirrored.Filled.Send, contentDescription = null) }
                    }
                }
            }
        }
    }
}

@Composable
private fun BitChatManageGroupDialog(
    membership: BitChatGroupMembership,
    names: Map<String, String>,
    saving: Boolean,
    error: String?,
    onDismiss: () -> Unit,
    onAdd: (String) -> Unit,
    onRemove: (String) -> Unit,
) {
    var removal by remember { mutableStateOf<BitChatGroupMember?>(null) }
    val pending = removal
    AlertDialog(
        onDismissRequest = {
            if (!saving) {
                if (pending != null) removal = null else onDismiss()
            }
        },
        title = { Text(if (pending == null) "Manage members" else "Remove group member?") },
        text = {
            if (pending != null) {
                val label = bitChatName(pending.nickname).ifBlank { "This member" }
                Text("$label will lose access to new group messages.")
            } else {
                Column(
                    modifier = Modifier.heightIn(max = 360.dp).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    membership.members.forEach { member ->
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Column(Modifier.weight(1f)) {
                                Text(bitChatName(member.nickname).ifBlank { "BitChat member" })
                                Text(
                                    if (member.isFounder) "Founder" else member.fingerprint.take(16),
                                    style = MaterialTheme.typography.bodySmall,
                                )
                            }
                            if (!member.isFounder) {
                                TextButton(enabled = !saving, onClick = { removal = member }) { Text("Remove") }
                            }
                        }
                    }
                    HorizontalDivider()
                    Text("Add nearby peers", style = MaterialTheme.typography.titleSmall)
                    if (membership.addablePeers.isEmpty()) Text("No nearby peers to add.")
                    membership.addablePeers.forEach { peer ->
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Column(Modifier.weight(1f)) {
                                Text(names[peer] ?: "BitChat peer")
                                Text(peer, style = MaterialTheme.typography.bodySmall)
                            }
                            TextButton(enabled = !saving, onClick = { onAdd(peer) }) { Text("Add") }
                        }
                    }
                    if (saving) Text("Saving…")
                    error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                }
            }
        },
        confirmButton = {
            if (pending != null) {
                TextButton(enabled = !saving, onClick = {
                    removal = null
                    onRemove(pending.fingerprint)
                }) { Text("Remove member") }
            } else {
                TextButton(enabled = !saving, onClick = onDismiss) { Text("Done") }
            }
        },
        dismissButton = {
            if (pending != null) {
                TextButton(enabled = !saving, onClick = { removal = null }) { Text("Cancel") }
            }
        },
    )
}

internal class BitChatGroupDraft {
    var name by mutableStateOf("")
    var selected by mutableStateOf(emptySet<String>())

    fun invitees(peers: Map<String, String>): List<String> = selected.filter { it in peers }
}

@Composable
internal fun BitChatCreateGroupDialog(
    peers: Map<String, String>,
    creating: Boolean,
    onDismiss: () -> Unit,
    onCreate: (String, List<String>) -> Unit,
) {
    val draft = remember { BitChatGroupDraft() }
    AlertDialog(
        onDismissRequest = { if (!creating) onDismiss() },
        title = { Text("New BitChat group") },
        text = { BitChatCreateGroupFields(draft, peers, creating) },
        confirmButton = { BitChatCreateGroupAction(draft, peers, creating, onCreate) },
        dismissButton = { TextButton(enabled = !creating, onClick = onDismiss) { Text("Cancel") } },
    )
}

@Composable
internal fun BitChatCreateGroupFields(
    draft: BitChatGroupDraft,
    peers: Map<String, String>,
    creating: Boolean,
) {
    val invitees = draft.invitees(peers)
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        DuoTextField(
            value = draft.name,
            onValueChange = { if (it.codePointCount(0, it.length) <= 40) draft.name = it },
            label = { Text("Group name") },
            modifier = Modifier.fillMaxWidth(),
            maxLines = 1,
        )
        if (peers.isNotEmpty()) {
            Text("Invite nearby peers", style = MaterialTheme.typography.titleSmall)
            Column(Modifier.heightIn(max = 200.dp).verticalScroll(rememberScrollState())) {
                peers.forEach { (id, label) ->
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Checkbox(
                            checked = id in draft.selected,
                            modifier = Modifier.semantics { contentDescription = "Invite peer $id" },
                            enabled = !creating && (id in draft.selected || invitees.size < 7),
                            onCheckedChange = { checked ->
                                draft.selected = if (checked) draft.selected + id else draft.selected - id
                            },
                        )
                        Column {
                            Text(label, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            Text(id, style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                }
            }
        } else {
            Text("Keep Nearby BitChat open until at least one peer appears.")
        }
    }
}

@Composable
internal fun BitChatCreateGroupAction(
    draft: BitChatGroupDraft,
    peers: Map<String, String>,
    creating: Boolean,
    onCreate: (String, List<String>) -> Unit,
) {
    val invitees = draft.invitees(peers)
    TextButton(
        enabled = draft.name.isNotBlank() && invitees.isNotEmpty() && !creating,
        onClick = { onCreate(draft.name.trim(), invitees) },
    ) { Text(if (creating) "Saving…" else "Create group") }
}

@Composable
internal fun BitChatInviteDialog(
    invite: BitChatGroupInvite,
    inviter: String,
    accepting: Boolean,
    current: Boolean,
    onDismiss: () -> Unit,
    onAccept: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = { if (!accepting) onDismiss() },
        title = { Text("Join ${bitChatName(invite.group.name).ifBlank { "BitChat group" }}?") },
        text = {
            Text(if (current) "Invited by $inviter · ${invite.group.memberCount} members"
                else "This invitation changed or expired. Close it to see current invitations.")
        },
        confirmButton = {
            TextButton(enabled = current && !accepting, onClick = onAccept) { Text("Accept invite") }
        },
        dismissButton = {
            TextButton(enabled = !accepting, onClick = onDismiss) { Text("Cancel") }
        },
    )
}

@Composable
private fun NearbyRow(
    title: String,
    detail: String,
    online: Boolean,
    group: Boolean = false,
    unread: Boolean = false,
    onClick: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 20.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        InitialsAvatar(title, 54, online = online, group = group)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(title, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(detail, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (unread) {
            Badge(
                containerColor = MaterialTheme.colorScheme.tertiary,
                modifier = Modifier.semantics { contentDescription = "Unread private messages" },
            )
        }
    }
}

@Composable
private fun NearbyBubble(line: NearbyLine, sender: String?) {
    val ink = if (line.own) LocalOnOwnFill.current else MaterialTheme.colorScheme.onSurface
    val fill = if (line.own) LocalOwnFill.current else MaterialTheme.colorScheme.surfaceContainerHigh
    val tail = 6.dp
    val corner = 20.dp
    Box(
        Modifier.fillMaxWidth().padding(start = if (line.own) 48.dp else 0.dp, end = if (line.own) 0.dp else 48.dp),
        contentAlignment = if (line.own) Alignment.CenterEnd else Alignment.CenterStart,
    ) {
        Surface(
            color = fill,
            contentColor = ink,
            shape = RoundedCornerShape(
                topStart = corner, topEnd = corner,
                bottomStart = if (line.own) corner else tail,
                bottomEnd = if (line.own) tail else corner,
            ),
        ) {
            Column(Modifier.padding(horizontal = 14.dp, vertical = 8.dp)) {
                if (!line.own && sender != null) {
                    Text(sender, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.primary)
                }
                Text(line.text, style = MaterialTheme.typography.bodyLarge)
                val delivery = when {
                    !line.own -> null
                    line.delivered -> "Delivered"
                    line.sentToBluetooth -> "Queued for Bluetooth"
                    else -> "Queued"
                }
                Text(
                    listOfNotNull(formatTime(line.time), delivery).joinToString(" · "),
                    style = MaterialTheme.typography.labelSmall,
                    color = ink.copy(alpha = 0.8f),
                    modifier = Modifier.align(Alignment.End),
                )
            }
        }
    }
}
