package com.duochat.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.duochat.app.data.ChatState
import com.duochat.app.data.MessageType
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONObject

internal typealias ChatTool = suspend (String, String, String) -> Result<String>

private data class Transfer(val id: String, val chat: String, val name: String, val outgoing: Boolean, val status: String)

@Composable
internal fun TransfersInbox(state: ChatState, tool: ChatTool, retry: (String) -> Unit, close: () -> Unit, open: (String) -> Unit) {
    var files by remember { mutableStateOf(emptyList<Transfer>()) }
    var wifi by remember { mutableStateOf(false) }
    var issue by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var loaded by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    suspend fun refresh() {
        val raw = tool("transfers", "", "").getOrNull()
        if (raw == null) {
            issue = "Could not load transfers."
            return
        }
        val data = JSONObject(raw)
        val items = data.getJSONArray("items")
        files = (0 until items.length()).map { index ->
            val row = items.getJSONObject(index)
            Transfer(row.getString("id"), row.getString("conversation"), row.getString("name"), row.getBoolean("outgoing"), row.getString("state"))
        }
        wifi = data.getBoolean("wifi_only")
        loaded = true
    }

    LaunchedEffect(Unit) { while (true) { refresh(); delay(2500) } }
    fun change(action: String, id: String = "", value: String = "") {
        if (busy) return
        busy = true
        scope.launch {
            issue = if (tool(action, id, value).isSuccess) null else "Could not update that transfer."
            refresh()
            busy = false
        }
    }
    val combined = files.associateByTo(LinkedHashMap()) { it.id }
    state.messages.values.asSequence().flatten().filter { it.type == MessageType.FILE && it.messageId in state.transfers }
        .forEach { message -> combined.putIfAbsent(message.messageId, Transfer(message.messageId, message.conversationId, message.text, message.senderId == state.uid, "sending")) }
    AlertDialog(
        title = { Text("Transfers") },
        onDismissRequest = close,
        confirmButton = { TextButton(onClick = close) { Text("Close") } },
        text = {
            Column {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Checkbox(checked = wifi, enabled = !busy && loaded, onCheckedChange = { change("wifi_only", value = it.toString()) })
                    Text("Send files over Wi-Fi only")
                }
                issue?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                if (combined.isEmpty() && loaded) Text("No file transfers yet.")
                LazyColumn(Modifier.heightIn(max = 360.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    items(combined.values.sortedBy { it.status == "complete" }, key = { it.id }) { file ->
                        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                            Column(Modifier.weight(1f)) {
                                TextButton(onClick = { open(file.chat) }) { Text(file.name) }
                                Text(when (file.status) {
                                    "sending" -> "Sending"
                                    "paused" -> "Paused"
                                    "wifi" -> "Waiting for Wi-Fi"
                                    "failed" -> "Failed"
                                    "complete" -> "Complete"
                                    else -> "Waiting for a connection or another device"
                                }, style = MaterialTheme.typography.bodySmall)
                                state.transfers[file.id]?.takeIf { file.status == "sending" }?.let { progress ->
                                    LinearProgressIndicator(progress = { progress.coerceIn(0f, 1f) })
                                }
                            }
                            if (file.outgoing) when (file.status) {
                                "failed" -> TextButton(onClick = { retry(file.id) }) { Text("Retry") }
                                "paused" -> TextButton(enabled = !busy, onClick = { change("resume", file.id) }) { Text("Resume") }
                                "waiting", "sending" -> TextButton(enabled = !busy, onClick = { change("pause", file.id) }) { Text("Pause") }
                            }
                        }
                    }
                }
            }
        },
    )
}
