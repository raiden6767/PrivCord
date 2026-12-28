package com.duochat.app.ui

import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.Icon
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.heightIn
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.duochat.app.AppUpdater
import com.duochat.app.UpdateDownload
import com.duochat.app.UpdateService
import com.duochat.app.UpdateSignal
import com.duochat.app.data.AppUpdate
import com.duochat.app.data.NetworkConfig
import com.duochat.app.data.UpdateInfo
import kotlinx.coroutines.launch

/** "Install" for a found update: downloads it, then Android asks the user to confirm. */
@Composable
fun UpdateInstallButton(info: UpdateInfo, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val download by UpdateSignal.download
    var message by remember { mutableStateOf<String?>(null) }
    val busy = download.busy
    val percent = download.percent
    Column(modifier) {
        if (busy) {
            DownloadPill(percent)
        } else if (UpdateSignal.installResult.awaitingConfirmation) {
            Button(modifier = Modifier.fillMaxWidth(), enabled = UpdateSignal.installResult.confirmationIntent != null, onClick = {
                UpdateSignal.installResult.confirmationIntent?.let { confirmation ->
                    runCatching { context.startActivity(Intent(confirmation)) }.onFailure { message = "Could not open Android's confirmation. Cancel and retry." }
                }
            }) { Text("Continue installation") }
            TextButton(onClick = {
                AppUpdater.cancelPending(context).onFailure { message = "Could not cancel the pending installation. Use Android's installer screen." }
            }) { Text("Cancel installation") }
        } else Button(
            modifier = Modifier.fillMaxWidth(),
            onClick = {
                if (!context.packageManager.canRequestPackageInstalls()) {
                    message = "Allow installing apps from PrivCord on the next screen, then come back and tap Install again."
                    runCatching {
                        context.startActivity(
                            Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${context.packageName}"))
                                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                        )
                    }.onFailure {
                        message = "Open Android Settings and allow PrivCord to install unknown apps, then try again."
                    }
                } else {
                    message = null
                    UpdateSignal.download.value = UpdateDownload(busy = true)
                    runCatching { UpdateService.start(context, info) }.onFailure {
                        UpdateSignal.download.value = UpdateDownload(message = "Could not start the download. Try again.")
                    }
                }
            },
        ) { Text("Install ${info.versionName}") }
        (message ?: download.message)?.let {
            Spacer(Modifier.height(6.dp))
            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

/** The Install button while downloading: same size, the whole pill fills with colour from the left as the download advances. */
@Composable
private fun DownloadPill(percent: Int) {
    if (percent < 0) {
        Column {
            androidx.compose.material3.LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
            Text("Downloading…", style = MaterialTheme.typography.bodySmall)
        }
        return
    }
    val progress by animateFloatAsState(percent.coerceIn(0, 100) / 100f, label = "download")
    val shape = RoundedCornerShape(50)
    Box(
        Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .clip(shape)
            .background(MaterialTheme.colorScheme.secondaryContainer)
            .semantics { progressBarRangeInfo = ProgressBarRangeInfo(progress, 0f..1f) },
        contentAlignment = Alignment.Center,
    ) {
        val fill = MaterialTheme.colorScheme.primary
        // The whole pill fills from the left, like a progress bar the size of the button.
        Box(Modifier.matchParentSize().drawBehind { drawRect(fill, size = Size(size.width * progress, size.height)) })
        val label = "Downloading… ${percent.coerceIn(0, 100)}%"
        Text(label, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurface)
        // The same label in the fill's text colour, shown only over the filled part so it stays readable on both sides.
        Box(
            Modifier.matchParentSize().drawWithContent {
                clipRect(right = size.width * progress) { this@drawWithContent.drawContent() }
            },
            contentAlignment = Alignment.Center,
        ) {
            Text(label, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onPrimary)
        }
    }
}

/** The prompt shown at start-up when a newer build exists. "Later" is remembered for a few days by the caller. */
@Composable
fun UpdateDialog(info: UpdateInfo, onLater: () -> Unit) {
    AlertDialog(
        onDismissRequest = onLater,
        title = { Text("Update available") },
        text = {
            Column {
                Text("PrivCord ${info.versionName} is ready. Your messages and settings stay as they are.")
                Spacer(Modifier.height(12.dp))
                UpdateInstallButton(info)
            }
        },
        confirmButton = {},
        dismissButton = { TextButton(onClick = onLater) { Text("Later") } },
    )
}

/** Settings: "Check now", with the result and an Install button. Blocked while Hide my IP or Tor is on. */
@Composable
fun UpdateCheckRow(network: NetworkConfig) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var checking by remember { mutableStateOf(false) }
    var status by remember { mutableStateOf<String?>(null) }
    var found by remember { mutableStateOf<UpdateInfo?>(null) }
    Column {
        if (AppUpdate.compatibleAbi(android.os.Build.SUPPORTED_ABIS.toList(), com.duochat.app.BuildConfig.PRIVCORD_TEST_UPDATES) == null) {
            Text("The published Android APK requires ARM64. In-app updates are unavailable on this device.",
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        } else if (!AppUpdate.mayCheck(network)) {
            Text(
                "Update checks are paused by your connection settings. A check contacts GitHub directly.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        } else {
            Button(
                modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
                enabled = !checking,
                onClick = {
                    checking = true
                    status = null
                    found = null
                    scope.launch {
                        AppUpdater.latest(context)
                            .onSuccess { info -> found = info; status = if (info == null) "You are up to date." else "Version ${info.versionName} is available." }
                            .onFailure { status = "Could not check for updates. Try again later." }
                        checking = false
                    }
                },
            ) {
                Icon(Icons.Filled.Refresh, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text(if (checking) "Checking…" else "Check for updates now")
            }
        }
        status?.let {
            Spacer(Modifier.height(6.dp))
            Text(it, style = MaterialTheme.typography.bodySmall)
        }
        found?.takeIf { AppUpdate.mayCheck(network) }?.let {
            Spacer(Modifier.height(8.dp))
            UpdateInstallButton(it)
        }
    }
}
