package com.duochat.app.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import kotlinx.coroutines.launch
import org.json.JSONObject

internal typealias ChatTool = suspend (String, String, String) -> Result<String>

@Composable
internal fun FileTransferSettings(tool: ChatTool) {
    var preferences by remember { mutableStateOf<JSONObject?>(null) }
    var issue by remember { mutableStateOf<String?>(null) }
    var updating by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    suspend fun refresh() {
        val raw = tool("file_transfer_settings", "", "").getOrNull()
        preferences = raw?.let { runCatching { JSONObject(it) }.getOrNull() }
        if (preferences == null) issue = "Could not load file transfer settings."
    }

    LaunchedEffect(Unit) { refresh() }

    fun update(action: String, value: String = "") {
        if (updating) return
        updating = true
        scope.launch {
            issue = if (tool(action, "", value).isSuccess) null else "Could not update file transfers."
            refresh()
            updating = false
        }
    }

    ToggleRow(
        title = "Send files over Wi-Fi only",
        description = "Outgoing files wait for a Wi-Fi connection.",
        checked = preferences?.optBoolean("wifi_only") == true,
        enabled = preferences != null && !updating,
        onChange = { update("wifi_only", it.toString()) },
    )
    if (preferences?.optBoolean("has_paused") == true) {
        OutlinedButton(onClick = { update("resume_paused_files") }, enabled = !updating) {
            Text("Resume paused uploads")
        }
    }
    issue?.let { Text(it, color = MaterialTheme.colorScheme.error) }
}
