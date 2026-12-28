package com.duochat.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import com.duochat.app.data.MatrixClient
import com.duochat.app.data.MatrixHistory
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

@Composable
internal fun MatrixTab(allowed: Boolean) {
    val lifecycle by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    if (!allowed) {
        Column(Modifier.padding(horizontal = 24.dp, vertical = 16.dp)) {
            Text("Matrix", style = MaterialTheme.typography.titleLarge)
            Text("Your current connection or privacy settings pause Matrix.")
        }
        return
    }
    if (lifecycle.isAtLeast(Lifecycle.State.STARTED)) MatrixRooms()
}

@Composable
private fun MatrixRooms() {
    val scope = rememberCoroutineScope()
    var homeserver by remember { mutableStateOf("") }
    var token by remember { mutableStateOf("") }
    var client by remember { mutableStateOf<MatrixClient?>(null) }
    var account by remember { mutableStateOf("") }
    var rooms by remember { mutableStateOf(emptyList<String>()) }
    var selected by remember { mutableStateOf<String?>(null) }
    var history by remember { mutableStateOf<MatrixHistory?>(null) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    fun load(action: suspend () -> Unit) {
        busy = true
        error = null
        scope.launch {
            try {
                action()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                error = failure.message ?: "Matrix could not complete that request."
            } finally {
                busy = false
            }
        }
    }

    val connected = client
    val room = selected
    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(horizontal = 24.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        item {
            Text("Matrix", style = MaterialTheme.typography.titleLarge)
            if (connected != null) Text(account, style = MaterialTheme.typography.bodyMedium)
        }
        if (connected == null) {
            item {
                Text("Connect to a homeserver to read joined rooms. Your session closes when you leave this tab.")
            }
            item {
                DuoTextField(
                    value = homeserver,
                    onValueChange = { homeserver = it.take(512) },
                    label = { Text("HTTPS homeserver URL") },
                    modifier = Modifier.fillMaxWidth(),
                    maxLines = 1,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                )
            }
            item {
                DuoTextField(
                    value = token,
                    onValueChange = { token = it.take(4096) },
                    label = { Text("Matrix access token") },
                    modifier = Modifier.fillMaxWidth(),
                    maxLines = 1,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                )
            }
            item {
                Button(enabled = !busy && homeserver.isNotBlank() && token.isNotBlank(), onClick = {
                    val candidateUrl = homeserver
                    val candidateToken = token
                    load {
                        val session = MatrixClient.open(candidateUrl, candidateToken)
                        val id = session.account()
                        val joined = session.joinedRooms()
                        account = id
                        rooms = joined
                        token = ""
                        client = session
                    }
                }) { Text(if (busy) "Connecting…" else "Connect") }
            }
        } else if (room == null) {
            item {
                Row {
                    TextButton(enabled = !busy, onClick = { load { rooms = connected.joinedRooms() } }) {
                        Text("Refresh rooms")
                    }
                    TextButton(enabled = !busy, onClick = {
                        client = null
                        account = ""
                        rooms = emptyList()
                        history = null
                        error = null
                    }) { Text("Disconnect") }
                }
                Text("Joined rooms", style = MaterialTheme.typography.titleSmall)
                if (rooms.isEmpty() && !busy) Text("No joined rooms.")
            }
            items(rooms, key = { it }) { id ->
                Column(
                    Modifier.fillMaxWidth().clickable(enabled = !busy) {
                        selected = id
                        history = null
                        load { history = connected.history(id) }
                    }.padding(vertical = 10.dp),
                ) {
                    Text(id, style = MaterialTheme.typography.bodyLarge)
                    HorizontalDivider(Modifier.padding(top = 10.dp))
                }
            }
        } else {
            item {
                Row {
                    TextButton(enabled = !busy, onClick = {
                        selected = null
                        history = null
                        error = null
                    }) { Text("Back to rooms") }
                    TextButton(enabled = !busy, onClick = { load { history = connected.history(room) } }) {
                        Text("Refresh messages")
                    }
                }
                Text(room, style = MaterialTheme.typography.titleSmall)
                val current = history
                if (current != null && current.encryptedCount > 0) {
                    Text("Encrypted events in this page require a Matrix encryption client.")
                } else if (current != null && current.lines.isEmpty()) {
                    Text("No recent text messages.")
                }
            }
            items(history?.lines.orEmpty(), key = { it.id }) { line ->
                Column(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
                    Text(line.sender, style = MaterialTheme.typography.labelMedium)
                    Text(line.body, style = MaterialTheme.typography.bodyLarge)
                }
            }
        }
        if (connected != null && busy) item { Text("Loading…") }
        error?.let { message -> item { Text(message, color = MaterialTheme.colorScheme.error) } }
    }
}
