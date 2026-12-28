package com.duochat.app.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.os.PersistableBundle
import android.text.format.Formatter
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.duochat.app.data.AppSettings
import com.duochat.app.engine.BatteryTest
import com.duochat.app.notifications.PrivCordPushService
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject

@Composable
internal fun BatteryAndDelivery(
    settings: AppSettings,
    update: (AppSettings.() -> AppSettings) -> Unit,
    wakeMailboxes: suspend () -> String,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var battery by remember { mutableStateOf(false) }
    var chooseMode by remember { mutableStateOf(false) }
    var picker by remember { mutableStateOf<List<String>?>(null) }
    var status by remember { mutableStateOf<String?>(null) }
    val service = PrivCordPushService
    val latestSettings by rememberUpdatedState(settings)

    fun setMode(connected: Boolean = false, periodic: Boolean = false) {
        update { copy(keepRunning = connected, periodicDelivery = periodic, pushDelivery = false, pushEndpoint = "", pushSecret = "") }
        status = null
        chooseMode = false
    }

    Text("Background delivery", style = MaterialTheme.typography.titleMedium)
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
        OutlinedButton(onClick = { chooseMode = true }, modifier = Modifier.weight(1f)) {
            Text(BatteryTest.mode(settings))
        }
        OutlinedButton(onClick = { battery = true }, modifier = Modifier.weight(1f)) { Text("Battery test") }
    }
    if (chooseMode) {
        AlertDialog(
            onDismissRequest = { chooseMode = false },
            title = { Text("Background delivery") },
            text = {
                Column(
                    Modifier.heightIn(max = 420.dp).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    DeliveryOption("Only while open", "Fetch messages when you open PrivCord.") { setMode() }
                    DeliveryOption("Periodic checks", "Let Android check in the background. Messages can arrive much later.") {
                        setMode(periodic = true)
                    }
                    DeliveryOption("Always connected", "Keep a connection open for faster alerts. Shows an ongoing notification.") {
                        setMode(connected = true)
                    }
                    if (settings.allowsPushWake) {
                        DeliveryOption("Push wake", "Use a self-hosted relay and a UnifiedPush distributor. Periodic checks are the fallback.") {
                            chooseMode = false
                            val found = runCatching { service.distributors(context) }.getOrDefault(emptyList())
                            if (found.isEmpty()) status = "Install a UnifiedPush distributor such as ntfy, then try again."
                            else picker = found
                        }
                    }
                }
            },
            confirmButton = { TextButton(onClick = { chooseMode = false }) { Text("Close") } },
        )
    }
    if (settings.pushDelivery && !settings.allowsPushWake) {
        Text("Push wake is paused by your connection settings.", style = MaterialTheme.typography.bodySmall)
    }
    if (settings.pushWakeEnabled) {
        Text(if (settings.pushEndpoint.isEmpty()) "Waiting for the distributor. Periodic checks are active."
            else "Distributor connected. Add the copied configuration to your relay.")
        OutlinedButton(enabled = settings.pushEndpoint.isNotEmpty(), onClick = {
            scope.launch {
                val configuration = runCatching {
                    val mailboxes = JSONArray(wakeMailboxes())
                    require(mailboxes.length() > 0 && latestSettings.pushWakeEnabled)
                    JSONArray().put(JSONObject().put("endpoint", settings.pushEndpoint)
                        .put("secret", settings.pushSecret).put("mailboxes", mailboxes)).toString(2)
                }.getOrNull()
                val clipboard = context.getSystemService(ClipboardManager::class.java)
                if (configuration == null || clipboard == null) {
                    status = "Could not copy the configuration. Make sure your PrivCord identity is ready."
                } else {
                    val clip = ClipData.newPlainText("PrivCord push configuration", configuration)
                    if (android.os.Build.VERSION.SDK_INT >= 24) {
                        clip.description.extras = PersistableBundle().apply { putBoolean("android.content.extra.IS_SENSITIVE", true) }
                    }
                    clipboard.setPrimaryClip(clip)
                    status = "Copied. Save it to the relay’s push bindings file. Keep the contents private."
                }
            }
        }) { Text("Copy relay configuration") }
    }
    status?.let { Text(it, style = MaterialTheme.typography.bodySmall) }

    if (battery) BatteryTestDialog(settings) { battery = false }
    picker?.takeIf { settings.allowsPushWake }?.let { packages ->
        AlertDialog(
            onDismissRequest = { picker = null },
            title = { Text("Choose a push distributor") },
            text = {
                Column(Modifier.heightIn(max = 360.dp).verticalScroll(rememberScrollState())) {
                    for (name in packages) {
                        val label = remember(name) {
                            runCatching {
                                val pm = context.packageManager
                                pm.getApplicationLabel(pm.getApplicationInfo(name, 0)).toString()
                            }.getOrDefault(name)
                        }
                        TextButton(onClick = {
                            if (!latestSettings.allowsPushWake) {
                                picker = null
                                return@TextButton
                            }
                            val secret = latestSettings.pushSecret.ifEmpty { service.newSecret() }
                            update {
                                if (allowsPushWake) {
                                    copy(keepRunning = false, periodicDelivery = false, pushDelivery = true,
                                        pushEndpoint = "", pushSecret = secret)
                                } else this
                            }
                            status = if (runCatching { service.register(context, name) }.isSuccess) null
                                else "Could not register with the distributor. Periodic checks are active."
                            picker = null
                        }) { Text(label) }
                    }
                }
            },
            confirmButton = {},
            dismissButton = { TextButton(onClick = { picker = null }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun DeliveryOption(title: String, description: String, select: () -> Unit) {
    Column {
        TextButton(onClick = select) { Text(title) }
        Text(description, style = MaterialTheme.typography.bodySmall)
    }
}

@Composable
private fun BatteryTestDialog(settings: AppSettings, close: () -> Unit) {
    val context = LocalContext.current
    val test = remember(context) { BatteryTest(context.applicationContext) }
    var active by remember { mutableStateOf(test.running()) }
    var results by remember { mutableStateOf(test.results()) }
    var error by remember { mutableStateOf<String?>(null) }
    AlertDialog(
        onDismissRequest = close,
        title = { Text("Battery test") },
        text = {
            Column(
                Modifier.heightIn(max = 440.dp).verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                    Text("Measures whole-phone battery drain and PrivCord’s network traffic.")
                Text("Unplug the phone, start the test, then lock it. For comparison, run each mode for the same length of time under similar conditions. An hour or longer gives a clearer reading.")
                active?.let { Text("Running in ${it.mode} mode. You can close this screen.") }
                error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                for (result in results) {
                    val minutes = (result.durationMs / 60_000).coerceAtLeast(0)
                    Column(
                        Modifier.fillMaxWidth().padding(vertical = 4.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Text("${result.start.mode} · $minutes min", style = MaterialTheme.typography.titleSmall)
                        val points = result.pointsUsed
                        if (points == null) {
                            Text("This run can’t be compared. The phone charged, restarted, changed delivery mode, or reported a higher charge.")
                        } else {
                            Text("Battery ${result.start.percent}% → ${result.end.percent}% ($points percentage points)")
                            result.chargeUsedMah?.let { Text("${String.format(java.util.Locale.getDefault(), "%.1f", it)} mAh used by the phone") }
                        }
                        result.appNetworkBytes?.let { Text("PrivCord traffic: ${Formatter.formatShortFileSize(context, it)}") }
                    }
                }
                if (results.isNotEmpty() && active == null) {
                    Row {
                        TextButton(onClick = { test.clear(); results = test.results() }) { Text("Clear results") }
                    }
                }
            }
        },
        confirmButton = {
            Button(onClick = {
                error = if (active == null) {
                    if (test.start(settings)) null else "Unplug the phone and try again. A battery reading is required."
                } else {
                    if (test.finish(settings) != null) null else "Could not read the battery. Try stopping the test again."
                }
                active = test.running()
                results = test.results()
            }) { Text(if (active == null) "Start test" else "Finish test") }
        },
        dismissButton = { TextButton(onClick = close) { Text("Close") } },
    )
}
