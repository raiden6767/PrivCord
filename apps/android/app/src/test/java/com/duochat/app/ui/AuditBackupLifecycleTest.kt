package com.duochat.app.ui

import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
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
class AuditBackupLifecycleTest {
    @get:Rule val compose = createComposeRule()
    private var launched = 0
    private val registry = object : ActivityResultRegistryOwner {
        override val activityResultRegistry = object : ActivityResultRegistry() {
            override fun <I, O> onLaunch(requestCode: Int, contract: ActivityResultContract<I, O>, input: I, options: ActivityOptionsCompat?) {
                launched++
            }
        }
    }
    private val visible = mutableStateOf(true)
    private var exports = 0
    private lateinit var complete: (Result<String>) -> Unit

    private fun mount() {
        compose.mainClock.autoAdvance = false
        compose.setContent {
            CompositionLocalProvider(LocalActivityResultRegistryOwner provides registry) {
                DuoChatTheme(AppSettings(theme = "dark")) {
                    if (visible.value) BackupSection(
                        onExport = { _, done -> exports++; complete = done },
                        onImport = { _, _, _ -> },
                        onSaved = {},
                    )
                }
            }
        }
        compose.mainClock.advanceTimeBy(200)
        compose.onNode(hasSetTextAction()).performTextInput("synthetic-passphrase")
        compose.mainClock.advanceTimeBy(200)
    }

    @Test fun manualBackupPreventsAnotherOperationUntilOriginalExportReturns() {
        mount()
        compose.onNodeWithText("Save backup").assertIsEnabled()
            .performSemanticsAction(SemanticsActions.OnClick)
        compose.runOnIdle { assertEquals(1, exports) }
        compose.mainClock.advanceTimeBy(200)
        compose.waitForIdle()
        compose.onNodeWithText("Save backup").assertIsNotEnabled()
        compose.onNodeWithText("Restore").assertIsNotEnabled()
        compose.runOnIdle { assertEquals(1, exports); complete(Result.failure(IllegalStateException("Export failed"))) }
        compose.mainClock.advanceTimeBy(200)
        compose.onNodeWithText("Save backup").assertIsEnabled()
        compose.onNodeWithText("Restore").assertIsEnabled()
    }

    @Test fun lateExportDoesNotLaunchPickerAfterLeavingBackupScreen() {
        mount()
        compose.onNodeWithText("Save backup").assertIsEnabled()
            .performSemanticsAction(SemanticsActions.OnClick)
        compose.runOnIdle { assertEquals(1, exports) }
        compose.mainClock.advanceTimeBy(200)
        compose.runOnIdle { visible.value = false }
        compose.mainClock.advanceTimeBy(200)
        compose.runOnIdle {
            complete(Result.success("synthetic encrypted backup"))
            assertEquals(0, launched)
        }
    }
}
