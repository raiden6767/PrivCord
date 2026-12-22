package com.duochat.app.ui

import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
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
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.duochat.app.engine.Diag
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.zip.GZIPOutputStream

// The log waiting for the file picker: kept outside the composition, which is rebuilt if the phone turns meanwhile.
private var pendingLog: String? = null

/**
 * Settings > Diagnostic log: a log of what the app and its screens did, kept on this phone only. It holds no message text,
 * names, keys or addresses. It is saved to a file the person chooses (nothing is uploaded) as Markdown, which can be sent
 * as it is, or compressed when it is long.
 */
@Composable
fun DiagLogSection(
    status: suspend () -> String,
    export: suspend (String) -> String,
    clear: suspend () -> Unit,
    setEnabled: suspend (Boolean) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var enabled by remember { mutableStateOf(false) }
    var entries by remember { mutableStateOf(0) }
    var loaded by remember { mutableStateOf(false) }
    var statusFailed by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(pendingLog != null) }

    suspend fun refresh() {
        try {
            val data = JSONObject(status())
            val nextEnabled = data.getBoolean("enabled")
            val nextEntries = data.getInt("entries")
            check(nextEntries >= 0)
            enabled = nextEnabled
            entries = nextEntries
            loaded = true
            statusFailed = false
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            loaded = false
            statusFailed = true
        }
    }
    LaunchedEffect(Unit) { refresh() }

    fun perform(error: String, action: suspend () -> Unit) {
        if (busy) return
        busy = true
        message = null
        scope.launch {
            try {
                action()
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                message = error
            } finally {
                busy = pendingLog != null
            }
        }
    }

    fun write(uri: Uri?, gzip: Boolean) {
        val text = pendingLog
        pendingLog = null
        busy = false
        if (uri != null && text == null) {
            // The screen was rebuilt (the phone turned) while the picker was open: remove the empty file it made.
            runCatching { android.provider.DocumentsContract.deleteDocument(context.contentResolver, uri) }
            message = "Log not saved. Try again."
            return
        }
        if (uri == null || text == null) return
        perform("Could not save the log.") {
            val ok = withContext(Dispatchers.IO) {
                runCatching {
                    AttachmentSave.complete(
                        {
                            context.contentResolver.openOutputStream(uri)?.use { out ->
                                if (gzip) GZIPOutputStream(out).use { it.write(text.toByteArray(Charsets.UTF_8)) }
                                else out.write(text.toByteArray(Charsets.UTF_8))
                            } ?: error("no stream")
                        },
                        { true },
                        { android.provider.DocumentsContract.deleteDocument(context.contentResolver, uri) },
                    )
                }.isSuccess
            }
            message = if (ok) "Log saved." else "Could not save the log."
            Diag.log("ui", "diagnostic log saved", "ok=$ok compressed=$gzip")
        }
    }
    val saveMd = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("text/markdown")) { write(it, false) }
    val saveGz = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/gzip")) { write(it, true) }

    fun stamp() = SimpleDateFormat("yyyyMMdd-HHmm", Locale.US).format(Date())

    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        ToggleRow(
            "Keep a diagnostic log on this phone",
            "Writes down what the app and its screens did (connections, messages going out, buttons pressed, errors) so a problem can be found. " +
                "No message text, names, keys or addresses go in it, and nothing is uploaded: it stays here until you save it. Turning this off empties it.",
            enabled,
            enabled = loaded && !busy,
        ) { on ->
            perform("Could not change diagnostic logging.") {
                setEnabled(on)
                refresh()
            }
        }
        if (statusFailed) {
            Text("Could not load diagnostic log status.", color = MaterialTheme.colorScheme.error)
            OutlinedButton(onClick = { perform("Could not load diagnostic log status.") { refresh() } }, enabled = !busy) {
                Text("Retry diagnostic status")
            }
        } else if (loaded) {
            Text(
                if (enabled) "$entries entries kept." else "Off.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (loaded && enabled) {
            fun prepareLog(gzip: Boolean) {
                perform("Could not prepare the diagnostic log.") {
                    Diag.log("ui", "tapped Save diagnostic log", "")
                    val text = export(Diag.about(context.applicationContext as android.app.Application))
                    check(text.isNotBlank()) { "No diagnostic log was returned" }
                    pendingLog = text
                    try {
                        if (gzip) saveGz.launch("privcord-log-${stamp()}.md.gz")
                        else saveMd.launch("privcord-log-${stamp()}.md")
                    } catch (e: Exception) {
                        pendingLog = null
                        throw e
                    }
                }
            }
            OutlinedButton(onClick = { prepareLog(false) }, enabled = !busy) { Text("Save the log (.md)") }
            OutlinedButton(onClick = { prepareLog(true) }, enabled = !busy) { Text("Save it compressed (.md.gz)") }
            OutlinedButton(onClick = {
                perform("Could not empty the log.") {
                    clear()
                    refresh()
                    message = "Log emptied."
                }
            }, enabled = !busy) { Text("Empty the log") }
        }
        message?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
        Text(
            "To report a problem, save the log and send the file along with what went wrong and roughly when.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}
