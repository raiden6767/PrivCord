package com.duochat.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.duochat.app.data.DonnyConnection

@Composable
internal fun DonnySettings(saved: DonnyConnection?, onSave: (DonnyConnection?) -> Unit) {
    var endpoint by remember(saved) { mutableStateOf(saved?.endpoint.orEmpty()) }
    var model by remember(saved) { mutableStateOf(saved?.model.orEmpty()) }
    var key by remember(saved) { mutableStateOf("") }
    var error by remember { mutableStateOf(false) }

    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text("Set up Donny for future AI chats. Use an HTTPS endpoint or a model running on this device.")
        DuoTextField(
            value = endpoint,
            onValueChange = { endpoint = it.take(1024); error = false },
            label = { Text("API endpoint") },
            modifier = Modifier.fillMaxWidth(),
            maxLines = 1,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
        )
        DuoTextField(
            value = model,
            onValueChange = { model = it.take(200); error = false },
            label = { Text("Model") },
            modifier = Modifier.fillMaxWidth(),
            maxLines = 1,
        )
        DuoTextField(
            value = key,
            onValueChange = { key = it.take(4096); error = false },
            label = { Text("API key (optional)") },
            modifier = Modifier.fillMaxWidth(),
            maxLines = 1,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
        )
        if (saved?.apiKey?.isNotEmpty() == true) {
            Text(
                "Leave the key blank to keep the saved key for this endpoint.",
                style = MaterialTheme.typography.bodySmall,
            )
        }
        if (error) {
            Text("Check the API endpoint, model, and key.", color = MaterialTheme.colorScheme.error)
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(enabled = endpoint.isNotBlank() && model.isNotBlank(), onClick = {
                val connection = DonnyConnection.configure(endpoint, model, key, saved)
                error = connection == null
                if (connection != null) {
                    key = ""
                    onSave(connection)
                }
            }) { Text("Save setup") }
            if (saved != null) {
                TextButton(onClick = { error = false; key = ""; onSave(null) }) { Text("Remove setup") }
            }
        }
    }
}
