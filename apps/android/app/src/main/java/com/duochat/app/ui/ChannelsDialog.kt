package com.duochat.app.ui

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Bookmark
import androidx.compose.material.icons.outlined.BookmarkBorder
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.MyLocation
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import com.duochat.app.data.ChannelView
import com.duochat.app.data.locationChannelName
import com.duochat.app.data.nearbyLocationAreas
import com.duochat.app.data.offlineAreaLabels

private val SUGGESTIONS = listOf("general", "random", "help", "news", "music", "tech")
private data class NearbyRoom(val code: String, val place: String?)

private fun areaLevel(code: String) = when (code.length) {
    5 -> "City"
    4 -> "Province"
    2 -> "Region"
    else -> "Area"
}

@OptIn(ExperimentalLayoutApi::class, ExperimentalMaterial3Api::class)
@Composable
fun ChannelsDialog(
    channels: List<ChannelView>,
    onJoin: (String, (Result<String>) -> Unit) -> Unit,
    onLeave: (String) -> Unit,
    onOpen: (String) -> Unit,
    onDismiss: () -> Unit,
    locationChannelsAllowed: Boolean,
    savedAreas: List<String>,
    onToggleSavedArea: (String) -> Unit,
) {
    val context = LocalContext.current
    fun hasLocationPermission() = ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_COARSE_LOCATION) ==
        PackageManager.PERMISSION_GRANTED

    var name by rememberSaveable { mutableStateOf("") }
    var areaCode by rememberSaveable { mutableStateOf("") }
    var nearby by remember { mutableStateOf(emptyList<NearbyRoom>()) }
    var locating by remember { mutableStateOf(locationChannelsAllowed && hasLocationPermission()) }
    var locationStatus by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted && locationChannelsAllowed) locating = true
        else locationStatus = "You can still join with an area code."
    }
    LaunchedEffect(locating, locationChannelsAllowed) {
        if (!locationChannelsAllowed) {
            nearby = emptyList()
            locating = false
        } else if (locating) {
            val codes = nearbyLocationAreas(context)
            val labels = codes.firstOrNull()?.let { offlineAreaLabels(context, it) }
            val places = listOf(labels?.city, labels?.province, labels?.region)
            nearby = codes.zip(places, ::NearbyRoom)
            locationStatus = if (nearby.isEmpty()) "Couldn't find your area. Try again or enter an area code." else null
            locating = false
        }
    }

    fun open(id: String) {
        onDismiss()
        onOpen(id)
    }

    fun join(raw: String) {
        if (busy) return
        channels.firstOrNull { it.name == raw }?.let {
            open(it.id)
            return
        }
        busy = true
        error = null
        onJoin(raw) { result ->
            busy = false
            result.onSuccess(::open)
                .onFailure { error = it.message ?: "Could not join this channel." }
        }
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.surfaceContainer,
    ) {
        Row(
            Modifier.fillMaxWidth().padding(start = 24.dp, end = 12.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text("Public channels", Modifier.weight(1f), style = MaterialTheme.typography.headlineSmall)
            IconButton(onClick = onDismiss) {
                Icon(Icons.Outlined.Close, contentDescription = "Close public channels")
            }
        }

        error?.let { message ->
            Text(message, Modifier.padding(start = 24.dp, end = 24.dp, bottom = 8.dp), color = MaterialTheme.colorScheme.error)
        }
        Column(
            Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())
                .padding(start = 24.dp, end = 24.dp, bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (locationChannelsAllowed) {
                Text("Location channels", style = MaterialTheme.typography.titleLarge)
                ChannelHint("Join a public room for your approximate area. Exact coordinates stay on this device.")
                if (nearby.isEmpty()) {
                    OutlinedButton(
                        enabled = !locating && !busy,
                        onClick = {
                            locationStatus = null
                            if (hasLocationPermission()) locating = true
                            else permission.launch(Manifest.permission.ACCESS_COARSE_LOCATION)
                        },
                    ) {
                        Icon(Icons.Outlined.MyLocation, contentDescription = null, modifier = Modifier.padding(end = 8.dp))
                        Text(if (locating) "Finding your area…" else "Find my area")
                    }
                }
                locationStatus?.let { ChannelHint(it) }
                if (nearby.isNotEmpty()) {
                    Text("Nearby", style = MaterialTheme.typography.titleSmall)
                    AreaRoomList(nearby, channels, savedAreas, busy, ::join, onToggleSavedArea)
                }
                val savedElsewhere = savedAreas.filter { code -> nearby.none { it.code == code } }
                if (savedElsewhere.isNotEmpty()) {
                    Text("Saved areas", style = MaterialTheme.typography.titleSmall)
                    AreaRoomList(savedElsewhere.map { NearbyRoom(it, null) }, channels, savedAreas, busy, ::join, onToggleSavedArea)
                }
                val area = locationChannelName(areaCode)
                DuoTextField(
                    value = areaCode,
                    onValueChange = { areaCode = it.take(12); error = null },
                    label = { Text("Area code") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                if (areaCode.isNotBlank() && area == null) ChannelHint("Enter a 2–5 character geohash.")
                OutlinedButton(enabled = area != null && !busy, onClick = { area?.let(::join) }) {
                    Text("Join area by code")
                }
                HorizontalDivider(Modifier.padding(vertical = 4.dp))
            }

            Text("Channels by name", style = MaterialTheme.typography.titleLarge)
            ChannelHint("Anyone who knows a public room's name can read it. Posts show your name and a short ID.")
            DuoTextField(
                value = name,
                onValueChange = { name = it.take(40); error = null },
                label = { Text("Channel name") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            Button(onClick = { join(name) }, enabled = name.isNotBlank() && !busy) { Text("Join channel") }
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                SUGGESTIONS.forEach { suggestion ->
                    AssistChip(onClick = { join(suggestion) }, enabled = !busy, label = { Text("#$suggestion") })
                }
            }
            if (channels.isNotEmpty()) {
                HorizontalDivider()
                Text("Your channels", style = MaterialTheme.typography.titleMedium)
                channels.forEach { channel ->
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        TextButton(onClick = { open(channel.id) }, modifier = Modifier.weight(1f)) { Text("#${channel.name}") }
                        TextButton(onClick = { onLeave(channel.id) }) { Text("Leave", color = MaterialTheme.colorScheme.error) }
                    }
                }
            }
        }
    }
}

@Composable
private fun ChannelHint(text: String) {
    Text(text, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

@Composable
private fun AreaRoomList(
    rooms: List<NearbyRoom>,
    channels: List<ChannelView>,
    savedAreas: List<String>,
    busy: Boolean,
    onJoin: (String) -> Unit,
    onToggleSavedArea: (String) -> Unit,
) {
    Surface(shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.surfaceContainerHigh) {
        Column {
            rooms.forEachIndexed { index, room ->
                val channelName = "area-${room.code}"
                val joined = channels.any { it.name == channelName }
                val saved = room.code in savedAreas
                if (index > 0) HorizontalDivider(Modifier.padding(horizontal = 16.dp))
                Row(
                    Modifier.fillMaxWidth().padding(end = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(
                        Modifier.weight(1f)
                            .clickable(enabled = !busy, role = Role.Button, onClickLabel = if (joined) "Open area" else "Join area") {
                                onJoin(channelName)
                            }
                            .padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalArrangement = Arrangement.spacedBy(3.dp),
                    ) {
                        Text(
                            room.place?.let { "${areaLevel(room.code)} · $it" } ?: areaLevel(room.code),
                            style = MaterialTheme.typography.titleMedium,
                        )
                        ChannelHint("#${room.code}${if (joined) " · Joined" else ""}")
                    }
                    IconButton(onClick = { onToggleSavedArea(room.code) }) {
                        Icon(
                            if (saved) Icons.Filled.Bookmark else Icons.Outlined.BookmarkBorder,
                            contentDescription = if (saved) "Remove saved area #${room.code}" else "Save area #${room.code}",
                            tint = if (saved) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}
