package com.duochat.app.ui

import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.IntentCompat
import com.duochat.app.data.ChatState

internal data class SharedDraft(
    val text: String?,
    val files: List<Uri>,
    val destination: String? = null,
    val error: String? = null,
) {
    companion object {
        private const val MAX_FILES = 5

        fun read(intent: Intent): SharedDraft? {
            if (intent.action != Intent.ACTION_SEND && intent.action != Intent.ACTION_SEND_MULTIPLE) return null
            // Shares supply temporary URI grants. A filesystem path or web address is never opened as an attachment.
            val streams = runCatching {
                if (intent.action == Intent.ACTION_SEND_MULTIPLE) {
                    IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
                } else {
                    listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
                }
            }.getOrDefault(emptyList())
            val clip = intent.clipData
            val fromClip = if (streams.isEmpty() && clip != null) {
                (0 until minOf(clip.itemCount, MAX_FILES + 1)).mapNotNull { clip.getItemAt(it).uri }
            } else emptyList()
            val files = (streams.ifEmpty { fromClip }).distinct()
            val text = (runCatching { intent.getCharSequenceExtra(Intent.EXTRA_TEXT) }.getOrNull()
                ?: clip?.takeIf { it.itemCount == 1 }?.getItemAt(0)?.text)?.toString()?.takeIf { it.isNotBlank() }
            val error = when {
                files.any { it.scheme != "content" || it.authority.isNullOrBlank() } -> "This app did not share a readable file."
                files.size > MAX_FILES -> "Share up to $MAX_FILES files at a time."
                text == null && files.isEmpty() -> "There’s no text or file to share."
                else -> null
            }
            return if (error == null) SharedDraft(text, files) else SharedDraft(null, emptyList(), error = error)
        }
    }
}

@Composable
internal fun ShareToChatDialog(
    draft: SharedDraft,
    state: ChatState,
    sending: Boolean,
    dismiss: () -> Unit,
    send: (String) -> Unit,
) {
    val destinations = state.chats.filter { chat ->
        chat.id == state.uid || state.contacts.any { it.uid == chat.id && it.direct } ||
            state.groups.any { it.groupId == chat.id && it.iAmMember }
    }.sortedBy { it.id != state.uid }
    val target = draft.destination
    // Keyed by what is shared: a new share from another app starts with no chat picked, not the last share's.
    var chosen by rememberSaveable(draft.text, draft.files) { mutableStateOf<String?>(null) }
    val destination = destinations.firstOrNull { it.id == (target ?: chosen) }
    AlertDialog(
        onDismissRequest = { if (!sending) dismiss() },
        title = { Text("Share to PrivCord") },
        text = {
            Column(Modifier.heightIn(max = 380.dp).verticalScroll(rememberScrollState())) {
                draft.text?.let { Text(it, maxLines = 4, overflow = TextOverflow.Ellipsis) }
                if (draft.files.isNotEmpty()) Text(if (draft.files.size == 1) "1 file" else "${draft.files.size} files")
                draft.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                if (destination == null && (draft.text != null || draft.files.isNotEmpty())) {
                    Text("Choose a chat")
                    destinations.forEach { chat ->
                        TextButton(enabled = !sending && target == null, onClick = { chosen = chat.id }) { Text(chat.title) }
                    }
                } else if (destination != null) {
                    Text("To ${destination.title}")
                    if (target == null) TextButton(enabled = !sending, onClick = { chosen = null }) { Text("Change chat") }
                }
            }
        },
        confirmButton = {
            if (destination != null && (draft.text != null || draft.files.isNotEmpty())) {
                TextButton(enabled = !sending, onClick = { send(destination.id) }) { Text(if (sending) "Sending…" else "Send") }
            }
        },
        dismissButton = { TextButton(enabled = !sending, onClick = dismiss) { Text("Cancel") } },
    )
}
