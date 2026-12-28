package com.duochat.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.duochat.app.data.TransportMode
import com.duochat.app.rustcore.PrivateProfileSelection

internal data class PrivateNetworksState(
    val selection: PrivateProfileSelection? = null,
    val loaded: Boolean = false,
    val busy: Boolean = false,
    val message: String? = null,
    val failed: Boolean = false,
)

@Composable
internal fun PrivateNetworksSection(viewModel: AppViewModel, onSwitch: () -> Unit) {
    val profiles by viewModel.privateNetworks.collectAsStateWithLifecycle()
    val settings by viewModel.settings.collectAsStateWithLifecycle()
    LaunchedEffect(viewModel) { viewModel.refreshPrivateNetworks() }

    var address by remember { mutableStateOf("") }
    var network by remember { mutableStateOf("") }
    var token by remember { mutableStateOf("") }
    val selection = profiles.selection
    val inPrivateMode = settings.network.transportMode == TransportMode.PRIVATE_NETWORK
    val needsRecovery = selection != null && inPrivateMode != (selection.active != null)
    val enabled = selection != null && !profiles.busy
    val colors = MaterialTheme.colorScheme

    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(
            "Private networks use a separate identity and chat history on this phone.",
            style = MaterialTheme.typography.bodyMedium,
            color = colors.onSurfaceVariant,
        )
        when {
            !profiles.loaded -> Text("Opening saved profiles…")
            selection == null -> {
                Text("Saved profiles couldn’t be opened.", color = colors.error)
                TextButton(enabled = !profiles.busy, onClick = viewModel::refreshPrivateNetworks) { Text("Try again") }
            }
            else -> {
                val active = selection.active
                if (needsRecovery) {
                    Text("Choose a profile to finish switching.", color = colors.error)
                } else if (active == null) {
                    Text("Public account is active", style = MaterialTheme.typography.titleMedium)
                }
                selection.profiles.forEach { profile ->
                    val selected = profile.namespace == active?.namespace && inPrivateMode
                    Row(
                        Modifier.fillMaxWidth().heightIn(min = 56.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Column(Modifier.weight(1f)) {
                            Text(profile.networkId, style = MaterialTheme.typography.titleMedium)
                            Text(
                                profile.origin.toString().trimEnd('/'),
                                style = MaterialTheme.typography.bodySmall,
                                color = colors.onSurfaceVariant,
                            )
                        }
                        if (selected) {
                            Text("Active", style = MaterialTheme.typography.labelMedium, color = colors.primary)
                        } else {
                            TextButton(enabled = enabled, onClick = {
                                onSwitch()
                                viewModel.selectPrivateNetwork(profile.namespace)
                            }) { Text("Switch") }
                        }
                    }
                }
                if (active != null || inPrivateMode) {
                    OutlinedButton(enabled = enabled, onClick = {
                        onSwitch()
                        viewModel.selectPrivateNetwork(null)
                    }) { Text("Return to public account") }
                }
            }
        }
        if (profiles.busy || profiles.message != null) {
            Text(
                profiles.message ?: "Working…",
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                style = MaterialTheme.typography.bodyMedium,
                color = if (profiles.failed) colors.error else colors.onSurfaceVariant,
            )
        }
        if (selection != null) {
            HorizontalDivider(Modifier.padding(vertical = 4.dp))
            Text("Add a private relay", style = MaterialTheme.typography.titleLarge)
            Text(
                if (settings.network.torMode) "Relay verification uses Tor. Start Orbot before adding a relay."
                else "Use the pinned link, network ID and membership token from your relay operator.",
                style = MaterialTheme.typography.bodySmall,
                color = colors.onSurfaceVariant,
            )
            DuoTextField(address, { address = it.take(512) }, Modifier.fillMaxWidth(),
                label = { Text("Pinned relay link") }, singleLine = true, readOnly = profiles.busy,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri))
            DuoTextField(network, { network = it.take(64) }, Modifier.fillMaxWidth(),
                label = { Text("Network ID") }, singleLine = true, readOnly = profiles.busy)
            DuoTextField(token, { token = it.take(512) }, Modifier.fillMaxWidth(),
                label = { Text("Membership token") }, singleLine = true, readOnly = profiles.busy,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                visualTransformation = PasswordVisualTransformation())
            Button(
                enabled = enabled && address.isNotBlank() && network.isNotBlank() && token.length >= 32,
                onClick = {
                    viewModel.addPrivateNetwork(address, network, token)
                    token = ""
                },
            ) { Text("Verify and save relay") }
        }
    }
}

@Composable
internal fun PrivateNetworksRecoveryDialog(viewModel: AppViewModel, onDismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
        title = { Text("Private networks") },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState())) {
                PrivateNetworksSection(viewModel, onSwitch = {})
            }
        },
        confirmButton = { TextButton(onClick = onDismiss) { Text("Close") } },
    )
}
