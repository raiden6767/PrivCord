package com.duochat.app.ui

import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.core.app.ActivityOptionsCompat
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.duochat.app.data.AppSettings
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.LEGACY)
@Config(sdk = [35], qualifiers = "w393dp-h851dp-xxhdpi", application = android.app.Application::class)
class AuditDiagnosticRecoveryTest {
    @get:Rule val compose = createComposeRule()
    private var pickerLaunches = 0
    private val registryOwner = object : ActivityResultRegistryOwner {
        override val activityResultRegistry = object : ActivityResultRegistry() {
            override fun <I, O> onLaunch(requestCode: Int, contract: ActivityResultContract<I, O>, input: I, options: ActivityOptionsCompat?) {
                pickerLaunches++
            }
        }
    }
    private fun log(
        status: suspend () -> String = { """{"enabled":true,"entries":7}""" },
        export: suspend (String) -> String = { "# Diagnostic log" },
        clear: suspend () -> Unit = {},
        setEnabled: suspend (Boolean) -> Unit = {},
    ) {
        compose.setContent {
            CompositionLocalProvider(LocalActivityResultRegistryOwner provides registryOwner) {
                DuoChatTheme(AppSettings(theme = "dark")) {
                    DiagLogSection(status, export, clear, setEnabled)
                }
            }
        }
    }

    @Test fun brokenStatusDoesNotLookLikeAnEmptyEnabledLogAndCanRetry() {
        var reads = 0
        log(status = { if (++reads == 1) "{}" else """{"enabled":true,"entries":7}""" })
        compose.onNodeWithText("Could not load diagnostic log status.").assertExists()
        compose.onNodeWithText("0 entries kept.").assertDoesNotExist()
        compose.onNodeWithText("Retry diagnostic status").performClick()
        compose.onNodeWithText("7 entries kept.").assertExists()
    }

    @Test fun rejectedClearDoesNotReportLogEmptied() {
        log(clear = { error("storage unavailable") })
        compose.onNodeWithText("Empty the log").performClick()
        compose.onNodeWithText("Could not empty the log.").assertExists()
        compose.onNodeWithText("Log emptied.").assertDoesNotExist()
        compose.onNodeWithText("7 entries kept.").assertExists()
    }

    @Test fun rejectedToggleDoesNotPretendThatLoggingIsOff() {
        log(setEnabled = { error("storage unavailable") })
        val toggle = compose.onNodeWithText("Keep a diagnostic log on this phone")
        toggle.performClick()
        compose.onNodeWithText("Could not change diagnostic logging.").assertExists()
        toggle.assertIsOn()
        compose.onNodeWithText("7 entries kept.").assertExists()
    }

    @Test fun blankExportDoesNotLaunchPickerForAnEmptyLog() {
        log(export = { "" })
        compose.onNodeWithText("Save the log (.md)").performClick()
        compose.onNodeWithText("Could not prepare the diagnostic log.").assertExists()
        compose.runOnIdle { assertEquals(0, pickerLaunches) }
        compose.onNodeWithText("Save the log (.md)").assertIsEnabled()
    }

    @Test fun fileTransferSettingsLoadFailureCanRecover() {
        var reads = 0
        compose.setContent {
            DuoChatTheme(AppSettings(theme = "dark")) {
                FileTransferSettings { _, _, _ ->
                    if (++reads == 1) Result.failure(IllegalStateException("Not ready"))
                    else Result.success("""{"wifi_only":true,"has_paused":false}""")
                }
            }
        }
        compose.onNodeWithText("Could not load file transfer settings.").assertExists()
        compose.onNodeWithText("Retry file transfer settings").performClick()
        compose.onNodeWithText("Send files over Wi-Fi only").assertIsOn()
        compose.onNodeWithText("Could not load file transfer settings.").assertDoesNotExist()
    }
}
