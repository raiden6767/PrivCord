package com.duochat.app.ui

import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.duochat.app.data.ContactView
import com.duochat.app.diagnostics.Check
import com.duochat.app.diagnostics.DiagnosticRun
import com.duochat.app.diagnostics.Outcome
import com.duochat.app.diagnostics.PhoneDiagnostics
import com.duochat.app.diagnostics.PhoneRole
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private var pendingPhoneReport: DiagnosticRun? = null

@Composable
fun PhoneTestTools(
    contacts: List<ContactView>,
    runTest: suspend (PhoneRole, String?, String?, (Check) -> Unit) -> DiagnosticRun,
) {
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val friends = contacts.filter { it.direct }
    var contactId by remember { mutableStateOf<String?>(null) }
    val selected = friends.firstOrNull { it.uid == contactId }
    var choosing by remember { mutableStateOf(false) }
    var enteredCode by remember { mutableStateOf("") }
    var hostCode by remember { mutableStateOf<String?>(null) }
    var result by remember { mutableStateOf<DiagnosticRun?>(null) }
    var job by remember { mutableStateOf<Job?>(null) }
    var running by remember { mutableStateOf(false) }
    var stage by remember { mutableStateOf<Check?>(null) }
    var status by remember { mutableStateOf<String?>(null) }
    var exportPending by remember { mutableStateOf(pendingPhoneReport) }

    val saver = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/zip")) { uri: Uri? ->
        val report = pendingPhoneReport
        pendingPhoneReport = null
        exportPending = null
        if (uri != null && report == null) {
            runCatching { android.provider.DocumentsContract.deleteDocument(context.contentResolver, uri) }
            status = "ZIP not saved. Run the test again."
        } else if (uri != null && report != null) scope.launch {
            val ok = withContext(Dispatchers.IO) {
                runCatching {
                    AttachmentSave.complete(
                        { context.contentResolver.openOutputStream(uri)?.use(report::writeZip) ?: error("no output") },
                        { true },
                        { android.provider.DocumentsContract.deleteDocument(context.contentResolver, uri) },
                    )
                }.isSuccess
            }
            status = if (ok) "ZIP saved. Attach it from Files to share it." else "Could not save the ZIP."
        }
    }

    fun start(role: PhoneRole) {
        if (running) return
        val peer = selected?.uid
        if (role != PhoneRole.SOLO && peer == null) return
        val code = when (role) {
            PhoneRole.HOST -> PhoneDiagnostics.newCode()
            PhoneRole.GUEST -> enteredCode
            PhoneRole.SOLO -> null
        }
        if (role == PhoneRole.GUEST && !PhoneDiagnostics.validCode(enteredCode)) return
        hostCode = code.takeIf { role == PhoneRole.HOST }
        result = null
        status = null
        stage = null
        running = true
        job = scope.launch {
            try {
                result = runTest(role, peer, code) { stage = it }
                status = if (role != PhoneRole.SOLO && result?.peer == null) {
                    "No report arrived from the other phone. You can still save this phone’s partial results."
                } else null
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                status = "The test stopped unexpectedly."
            } finally {
                stage = null
                running = false
                hostCode = null
            }
        }
    }

    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text("Phone diagnostics", style = MaterialTheme.typography.titleMedium)
        Text(
            "Run the checks on this phone, or test the real chat with someone who has the same test build. " +
                "Both people must opt in. Test messages and files will appear in the selected chat. " +
                "The ZIP contains check results and timing only. It does not contain chats, test files, or secrets.",
            style = MaterialTheme.typography.bodySmall,
        )
        OutlinedButton(enabled = !running, onClick = { start(PhoneRole.SOLO) }) { Text("Run on this phone") }
        Box {
            OutlinedButton(enabled = !running && friends.isNotEmpty(), onClick = { choosing = true }) {
                Text(selected?.name ?: "Choose a friend for a paired test")
            }
            DropdownMenu(expanded = choosing, onDismissRequest = { choosing = false }) {
                friends.forEach { friend ->
                    DropdownMenuItem(text = { Text(friend.name) }, onClick = { contactId = friend.uid; choosing = false })
                }
            }
        }
        if (selected != null) {
            Text("On both phones, choose each other here and keep this screen open.", style = MaterialTheme.typography.bodySmall)
            OutlinedButton(enabled = !running, onClick = { start(PhoneRole.HOST) }) {
                Text("Host test and show code")
            }
            OutlinedTextField(
                value = enteredCode,
                onValueChange = { enteredCode = it.uppercase().filter { c -> c in 'A'..'F' || c in '0'..'9' }.take(12) },
                enabled = !running, singleLine = true, label = { Text("Enter the host’s code") },
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedButton(enabled = !running && PhoneDiagnostics.validCode(enteredCode), onClick = { start(PhoneRole.GUEST) }) {
                Text("Consent and join test")
            }
        }
        hostCode?.let { Text("Share this code with your friend: $it", style = MaterialTheme.typography.bodyMedium) }
        if (running) {
            stage?.let { Text("Checking: ${it.label()}", style = MaterialTheme.typography.bodySmall) }
            OutlinedButton(onClick = {
                job?.cancel()
                status = "Stopped. Test messages already sent are not deleted."
            }) { Text("Stop test") }
        }
        status?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
        result?.let { run ->
            Text("This phone: ${run.local.failures} failed or timed out", style = MaterialTheme.typography.bodyMedium)
            run.peer?.let { Text("Other phone: ${it.failures} failed or timed out", style = MaterialTheme.typography.bodyMedium) }
            run.local.steps.filterValues { it.outcome != Outcome.SKIPPED }.forEach { (check, step) ->
                Text("${check.label()}: ${step.outcome.name.lowercase().replace('_', ' ')}", style = MaterialTheme.typography.bodySmall)
            }
            OutlinedButton(enabled = !running && exportPending == null, onClick = {
                if (pendingPhoneReport == null) {
                    pendingPhoneReport = run
                    exportPending = run
                    runCatching { saver.launch("privcord-phone-diagnostics.zip") }.onFailure {
                        pendingPhoneReport = null
                        exportPending = null
                        status = "Could not open the ZIP file picker."
                    }
                }
            }) { Text("Save diagnostics ZIP") }
        }
    }
}

private fun Check.label() = name.lowercase().replace('_', ' ').replaceFirstChar { it.uppercase() }
