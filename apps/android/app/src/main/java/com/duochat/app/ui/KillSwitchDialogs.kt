package com.duochat.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import com.duochat.app.security.KillSwitchMode
import com.duochat.app.security.KillSwitchPlanStep
import com.duochat.app.security.KillSwitchPlans
import com.duochat.app.security.KillSwitchReport
import com.duochat.app.security.KillSwitchScope
import com.duochat.app.security.KillSwitchStepResult
import com.duochat.app.security.StepStatus
import com.duochat.app.security.summarizeReport

/**
 * Emergency deletion dialogs (NUKE DUOCHAT + per-chat options).
 *
 * Renders the shared truthful checklist report: a check = erased, muted text
 * = not applicable on this platform (skipped), red = failed, spinner = not
 * done yet. A partial report is always labeled as partial — never as
 * complete — so the UI cannot lie about deletion.
 */

@Composable
private fun statusColor(status: StepStatus) = when (status) {
    StepStatus.ERASED -> MaterialTheme.colorScheme.primary
    StepStatus.FAILED -> MaterialTheme.colorScheme.error
    StepStatus.SKIPPED -> MaterialTheme.colorScheme.onSurfaceVariant
}

@Composable
private fun StepList(steps: List<KillSwitchPlanStep>, report: KillSwitchReport?) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        for (step in steps) {
            val result: KillSwitchStepResult? =
                report?.steps?.firstOrNull { it.stepId == step.id }
            Row(verticalAlignment = Alignment.Top) {
                when {
                    result == null && report?.finishedAt != null -> Icon(
                        Icons.Filled.Warning,
                        contentDescription = "Unconfirmed",
                        tint = MaterialTheme.colorScheme.error,
                        modifier = Modifier.size(16.dp),
                    )
                    result == null -> CircularProgressIndicator(
                        modifier = Modifier.size(14.dp),
                        strokeWidth = 2.dp,
                    )
                    result.status == StepStatus.ERASED -> Icon(
                        Icons.Filled.Check,
                        contentDescription = null,
                        tint = statusColor(result.status),
                        modifier = Modifier.size(16.dp),
                    )
                    else -> Icon(
                        Icons.Filled.Warning,
                        contentDescription = null,
                        tint = statusColor(result.status),
                        modifier = Modifier.size(16.dp),
                    )
                }
                Spacer(Modifier.width(10.dp))
                Column(Modifier.weight(1f)) {
                    Text(step.label, style = MaterialTheme.typography.bodyMedium)
                    Text(
                        if (result == null && report?.finishedAt != null) "Erasure could not be confirmed." else result?.details ?: step.detail,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

/* ------------------------------------------------------------------ */
/* Erase everything (Settings → Security → Emergency Actions)              */
/* ------------------------------------------------------------------ */

@Composable
fun NukeDialog(
    onDismiss: () -> Unit,
    onRun: () -> Unit,
    report: KillSwitchReport?,
    onDone: () -> Unit,
    autoRun: Boolean = false,
) {
    val steps = remember {
        KillSwitchPlans.planSteps(KillSwitchScope.APPLICATION, KillSwitchMode.LOCAL_ONLY)
    }
    var requested by remember { mutableStateOf(false) }
    val launched = requested || report != null
    // Progress is only present once the executor persisted its first report;
    // between pressing the button and that point show a spinner.
    val running = launched && (report == null || report.finishedAt == null)
    val finished = launched && report != null && report.finishedAt != null
    // Panic wipe: no questions, and straight back to the start once everything is gone.
    androidx.compose.runtime.LaunchedEffect(autoRun) { if (autoRun && !launched) { requested = true; onRun() } }
    androidx.compose.runtime.LaunchedEffect(autoRun, finished) {
        if (autoRun && finished && summarizeReport(report!!).complete) onDone()
    }

    Dialog(onDismissRequest = { if (finished) onDone() else if (!running) onDismiss() }) {
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(24.dp),
            color = MaterialTheme.colorScheme.surface,
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(20.dp),
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(
                        Icons.Filled.Warning,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.error,
                        modifier = Modifier.size(22.dp),
                    )
                    Spacer(Modifier.width(10.dp))
                    Text(
                        "Erase everything on this phone",
                        style = MaterialTheme.typography.headlineSmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                }
                Spacer(Modifier.height(10.dp))
                when {
                    !launched -> {
                        Text(
                            "Permanently remove your identity, chats, contacts, files and settings from this phone. Other devices and backups keep their copies.",
                            style = MaterialTheme.typography.bodyMedium,
                        )
                        Text(
                            "You’ll need your recovery phrase to restore your identity.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.padding(top = 8.dp),
                        )
                        Spacer(Modifier.height(16.dp))
                        Button(
                            modifier = Modifier.fillMaxWidth(),
                            onClick = { if (!requested && report == null) { requested = true; onRun() } },
                            colors = ButtonDefaults.buttonColors(
                                containerColor = MaterialTheme.colorScheme.error,
                                contentColor = MaterialTheme.colorScheme.onError,
                            ),
                        ) { Text("Erase now") }
                        FilledTonalButton(modifier = Modifier.fillMaxWidth(), onClick = onDismiss) { Text("Cancel") }
                    }
                    !finished -> {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
                            Text(
                                "Erasing… keep this screen open until the report is finished.",
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                    }
                    else -> {
                        val summary = summarizeReport(report!!)
                        if (summary.complete) {
                            Text(
                                "Erase finished. Everything PrivCord could remove on this " +
                                    "device was removed.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = accentInk(),
                            )
                        } else {
                            Text(
                                "Partial erase. Some data may remain on this phone. You can try again from Settings.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.error,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                        Spacer(Modifier.height(8.dp))
                        Button(onClick = onDone) {
                            Text(if (summary.complete) "Done — return to setup" else "Close")
                        }
                    }
                }
                if (launched) {
                    Spacer(Modifier.height(12.dp))
                    if (report?.steps?.any { it.stepId == "engine.wipe" && it.status == StepStatus.FAILED } == true) {
                        Text("The local message database could not be erased.", color = MaterialTheme.colorScheme.error)
                    }
                    StepList(steps, report)
                }
            }
        }
    }
}
