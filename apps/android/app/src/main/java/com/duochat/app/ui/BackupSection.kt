package com.duochat.app.ui

import android.net.Uri
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Backup passphrases: at least this long (the engine refuses shorter ones too). */
private const val MIN_PASS = 12

// The backup waiting for the file picker: kept outside the composition, which is rebuilt if the phone rotates meanwhile.
private var pendingBackupText: String? = null
// The passphrase a restore or the folder picker will use: the field above is cleared when the screen is rebuilt meanwhile.
private var pendingRestorePass: String? = null
private var pendingFolderPass: String? = null

/**
 * Encrypted backup of chats, groups, photos and files to a file you choose, and automatic weekly backups to a folder.
 * For a one-off backup the passphrase is never stored; for automatic ones it is kept on the phone, Keystore-encrypted.
 */
@Composable
fun BackupSection(
    onExport: (String, (Result<String>) -> Unit) -> Unit,
    onImport: (String, String, (Result<String>) -> Unit) -> Unit,
    onSaved: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var pass by remember { mutableStateOf("") }
    var status by remember { mutableStateOf<String?>(null) }
    var manualBusy by remember { mutableStateOf(pendingBackupText != null || pendingRestorePass != null) }
    var active by remember { mutableStateOf(true) }
    DisposableEffect(Unit) {
        active = true
        onDispose { active = false }
    }
    val saver = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("text/plain")) { uri: Uri? ->
        val text = pendingBackupText; pendingBackupText = null
        if (uri == null) {
            manualBusy = false
        } else if (text == null) {
            // The app was restarted while the picker was open: remove the empty file it made.
            runCatching { android.provider.DocumentsContract.deleteDocument(context.contentResolver, uri) }
            status = "Backup not saved. Try again."
            manualBusy = false
        } else scope.launch {
            try {
                val ok = withContext(Dispatchers.IO) {
                    runCatching {
                        AttachmentSave.complete(
                            { context.contentResolver.openOutputStream(uri)?.use { it.write(text.toByteArray()) } ?: error("no stream") },
                            { true },
                            { android.provider.DocumentsContract.deleteDocument(context.contentResolver, uri) },
                        )
                    }.isSuccess
                }
                if (ok) onSaved()
                status = if (ok) "Backup saved." else "Could not save the backup."
            } finally {
                manualBusy = false
            }
        }
    }
    val opener = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
        val typed = pendingRestorePass; pendingRestorePass = null
        if (uri == null) {
            manualBusy = false
            return@rememberLauncherForActivityResult
        }
        if (typed == null) {
            status = "Type the passphrase again, then restore."
            manualBusy = false
            return@rememberLauncherForActivityResult
        }
        scope.launch {
            val text = withContext(Dispatchers.IO) {
                runCatching { context.contentResolver.openInputStream(uri)?.use { com.duochat.app.data.readCapped(it, -1, MAX_BACKUP_READ)?.let { b -> String(b) } } }.getOrNull()
            }
            if (text == null) {
                status = "Could not read that file (is it a PrivCord backup?)."
                manualBusy = false
                return@launch
            }
            runCatching {
                onImport(text, typed) { r ->
                    if (active) {
                        status = r.fold({ it }, { it.message ?: "Could not restore." })
                        manualBusy = false
                    }
                }
            }.onFailure {
                status = "Could not restore."
                manualBusy = false
            }
        }
    }
    Column(Modifier.fillMaxWidth()) {
        Text(
            "Save your chats, groups, photos and files (the newest 50 MB) to a file, locked with a passphrase you " +
                "choose (at least $MIN_PASS characters). Restoring adds what is missing; it never overwrites newer " +
                "messages. Your recovery phrase is not in the backup: keep your 12 words too.",
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Spacer(Modifier.height(8.dp))
        DuoSecretField(
            value = pass, onValueChange = { pass = it }, label = { Text("Backup passphrase") }, modifier = Modifier.fillMaxWidth(),
        )
        Spacer(Modifier.height(8.dp))
        Row {
            OutlinedButton(enabled = pass.length >= MIN_PASS && !manualBusy, onClick = {
                if (manualBusy) return@OutlinedButton
                manualBusy = true
                status = null
                runCatching {
                    onExport(pass) { r ->
                        // The old launcher is no longer registered after leaving or rotating this screen.
                        if (active) r.onSuccess {
                            pendingBackupText = it
                            runCatching { saver.launch("privcord-backup.txt") }.onFailure {
                                pendingBackupText = null
                                manualBusy = false
                                status = "Could not open the backup file picker."
                            }
                        }.onFailure {
                            status = it.message ?: "Could not create the backup."
                            manualBusy = false
                        }
                    }
                }.onFailure {
                    status = "Could not create the backup."
                    manualBusy = false
                }
            }) { Text("Save backup") }
            Spacer(Modifier.width(8.dp))
            OutlinedButton(enabled = pass.length >= MIN_PASS && !manualBusy, onClick = {
                if (manualBusy) return@OutlinedButton
                manualBusy = true
                status = null
                pendingRestorePass = pass
                runCatching { opener.launch(arrayOf("*/*")) }.onFailure {
                    pendingRestorePass = null
                    manualBusy = false
                    status = "Could not open the restore file picker."
                }
            }) { Text("Restore") }
        }
        status?.let { Text(it, style = MaterialTheme.typography.bodySmall, modifier = Modifier.fillMaxWidth()) }
        Spacer(Modifier.height(16.dp))
        AutomaticBackups(pass, onExport, onSaved)
    }
}

/** Weekly backups to a folder, made with nobody there (the passphrase typed above is kept, Keystore-encrypted). */
@Composable
private fun AutomaticBackups(pass: String, onExport: (String, (Result<String>) -> Unit) -> Unit, onSaved: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var folder by remember { mutableStateOf(com.duochat.app.data.AutoBackup.folder(context)) }
    var note by remember { mutableStateOf<String?>(null) }
    var automaticBusy by remember { mutableStateOf(false) }
    val export: suspend (String) -> Result<String> = { p ->
        kotlinx.coroutines.suspendCancellableCoroutine { cont -> onExport(p) { r -> if (cont.isActive) cont.resumeWith(Result.success(r)) } }
    }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri: Uri? ->
        val typed = pendingFolderPass; pendingFolderPass = null
        if (uri == null) return@rememberLauncherForActivityResult
        if (typed == null) { note = "Type the passphrase again, then choose the folder."; return@rememberLauncherForActivityResult }
        runCatching { com.duochat.app.data.AutoBackup.enable(context, uri, typed) }
            .onSuccess {
                folder = uri
                automaticBusy = true
                scope.launch {
                    try {
                        val ok = com.duochat.app.data.AutoBackup.runIfDue(context, export, force = true)
                        if (ok == true) onSaved()
                        note = if (ok == true) "Automatic backups are on. The first one is saved." else com.duochat.app.data.AutoBackup.lastError(context)
                    } finally { automaticBusy = false }
                }
            }
            .onFailure { note = "That folder can't be used. Choose another one." }
    }
    Text("Automatic backups", style = MaterialTheme.typography.titleSmall)
    val current = folder
    if (current == null) {
        Text(
            "Once a week, save a backup to a folder you choose (on this phone, an SD card, or a synced cloud folder). " +
                "Uses the passphrase above, which is then kept on this phone, encrypted. The three newest are kept.",
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Spacer(Modifier.height(8.dp))
        OutlinedButton(enabled = pass.length >= MIN_PASS && !automaticBusy, onClick = {
            pendingFolderPass = pass
            runCatching { picker.launch(null) }.onFailure {
                pendingFolderPass = null
                note = "Could not open the backup folder picker. Try another file manager or folder."
            }
        }) { Text("Choose folder and turn on") }
    } else {
        val revision by com.duochat.app.data.AutoBackup.statusRevision.collectAsState()
        val last = remember(revision) { com.duochat.app.data.AutoBackup.lastAt(context) }
        Text(
            if (last > 0) "On. Last backup: " + java.text.DateFormat.getDateTimeInstance().format(java.util.Date(last)) else "On. No backup yet.",
            style = MaterialTheme.typography.bodySmall,
        )
        remember(revision) { com.duochat.app.data.AutoBackup.lastError(context) }?.let {
            Text("Last try failed: $it", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
        }
        Spacer(Modifier.height(8.dp))
        Row {
            OutlinedButton(enabled = !automaticBusy, onClick = {
                if (!automaticBusy) {
                    automaticBusy = true
                    scope.launch {
                        try {
                            val ok = com.duochat.app.data.AutoBackup.runIfDue(context, export, force = true)
                            if (ok == true) onSaved()
                            note = if (ok == true) "Backup saved." else com.duochat.app.data.AutoBackup.lastError(context)
                        } finally { automaticBusy = false }
                    }
                }
            }) { Text(if (automaticBusy) "Backing up…" else "Back up now") }
            Spacer(Modifier.width(8.dp))
            OutlinedButton(enabled = !automaticBusy, onClick = {
                runCatching { com.duochat.app.data.AutoBackup.disable(context) }
                    .onSuccess { folder = null; note = "Automatic backups are off." }
                    .onFailure { note = it.message ?: "Could not turn off automatic backups." }
            }) { Text("Turn off") }
        }
    }
    note?.let { Text(it, style = MaterialTheme.typography.bodySmall, modifier = Modifier.fillMaxWidth()) }
}

/** A backup holds at most the newest 50 MB of files plus the chats; a file far bigger than that is not one. */
private const val MAX_BACKUP_READ = 256L * 1024 * 1024
