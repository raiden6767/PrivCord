package com.duochat.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Density
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.assertIsEnabled
import com.duochat.app.security.KillSwitchMode
import com.duochat.app.security.KillSwitchReport
import com.duochat.app.security.KillSwitchScope
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.duochat.app.data.AppSettings
import com.duochat.app.data.ChatMessage
import com.duochat.app.data.ChatState
import com.duochat.app.data.ChatSummary
import com.duochat.app.data.ContactTrust
import com.duochat.app.data.ContactView
import com.duochat.app.data.DeliveryState
import com.duochat.app.data.EnginePhase
import com.duochat.app.data.FileMeta
import com.duochat.app.data.InviteRequest
import com.duochat.app.data.LinkStatus
import com.duochat.app.data.MessageType
import com.duochat.app.data.UpdateInfo
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * The screens, dialogs and message shapes ScreensRenderTest does not cover: every kind of file message (with progress,
 * including a broken NaN/infinite one), deleted and failed messages, very long and right-to-left text, the Settings
 * screen in every mode, and every dialog. Each is composed, laid out and its semantics read (a NaN progress value or a
 * crash anywhere fails the test). Subclass it with another @Config to run all of it on another kind of device.
 */
@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.LEGACY)
@Config(sdk = [35], qualifiers = "w393dp-h851dp-xxhdpi", application = android.app.Application::class)
open class MoreScreensRenderTest {
    @get:Rule
    val compose = createComposeRule()

    open val fontScale = 1.0f

    /**
     * Not covered here: ChannelsDialog and FriendDetailsDialog. They focus a text field the moment they open, and its
     * blinking cursor is an animation that never finishes, so the test rule can never reach "idle" (even setContent
     * waits for it and fails). A harness limit, not an app loop; those two are checked by hand on a device.
     */
    private fun snapshot(content: @Composable () -> Unit) {
        compose.mainClock.autoAdvance = false
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(density.density, fontScale)) { content() }
        }
        compose.mainClock.advanceTimeBy(400)
        // Reading the semantics tree is what Android's content capture does when a screen appears.
        val bad = compose.onAllNodes(androidx.compose.ui.test.SemanticsMatcher.keyIsDefined(androidx.compose.ui.semantics.SemanticsProperties.ProgressBarRangeInfo), useUnmergedTree = true)
            .fetchSemanticsNodes()
            .map { it.config[androidx.compose.ui.semantics.SemanticsProperties.ProgressBarRangeInfo] }
            .filter { !it.current.isFinite() }
        org.junit.Assert.assertTrue("progress bars with a non-finite value: $bad", bad.isEmpty())
    }

    private val me = "me-uid"
    private val ann = "ann-uid"
    private val now = System.currentTimeMillis()

    private fun msg(
        id: String, from: String, text: String, minsAgo: Int, state: DeliveryState = DeliveryState.READ,
        file: FileMeta? = null, deleted: Boolean = false,
    ) = ChatMessage(
        messageId = id, clientMessageId = id, senderId = from, text = text, clientCreatedAt = now - minsAgo * 60_000L,
        deliveryState = state, conversationId = ann, type = if (file != null) MessageType.FILE else MessageType.TEXT,
        file = file, deleted = deleted,
    )

    private val friend = ContactView(ann, "Ann Lee", ContactTrust.VERIFIED, null, true, LinkStatus.CONNECTED, null, "1")

    private val base = ChatState(
        phase = EnginePhase.READY, uid = me, contacts = listOf(friend),
        chats = listOf(ChatSummary(ann, false, "Ann Lee", "hi", now, 0, LinkStatus.CONNECTED, "Connected")),
    )

    private fun sha() = "0".repeat(64)

    private val registryOwner = object : androidx.activity.result.ActivityResultRegistryOwner {
        override val activityResultRegistry = object : androidx.activity.result.ActivityResultRegistry() {
            override fun <I, O> onLaunch(
                requestCode: Int, contract: androidx.activity.result.contract.ActivityResultContract<I, O>, input: I,
                options: androidx.core.app.ActivityOptionsCompat?,
            ) = Unit
        }
    }

    private fun noop1(@Suppress("UNUSED_PARAMETER") a: String) = Unit

    @Composable
    private fun chat(state: ChatState, dark: Boolean = true) {
        CompositionLocalProvider(androidx.activity.compose.LocalActivityResultRegistryOwner provides registryOwner) {
            DuoChatTheme(AppSettings(theme = if (dark) "dark" else "light")) {
                ChatScreen(
                    state = state, conversationId = ann, muteUntil = 0L, archived = false, onBack = {},
                    onSend = { _, _, _ -> }, onSendFile = { _, _, _, _, _ -> }, loadFile = { null },
                    onRetry = ::noop1, onClearNotice = {}, onOpenDetails = {}, onVerify = {}, onMuteUntil = {}, onSetArchived = {},
                    onClearChat = {}, onConnectBluetooth = {}, onLeaveChannel = {}, onMuteSender = ::noop1,
                )
            }
        }
    }

    // ---- chat: every kind of message ----

    @Test
    fun everyKindOfFile() = snapshot {
        val files = listOf(
            FileMeta("holiday.jpg", "image/jpeg", 2_400_000, sha()), FileMeta("clip.mp4", "video/mp4", 17_000_000, sha()),
            FileMeta("voice-note.webm", "audio/webm", 48_000, sha()), FileMeta("report.pdf", "application/pdf", 900_000, sha()),
            FileMeta("a-file-with-a-really-quite-long-name-that-keeps-going-and-going.tar.gz", "application/gzip", 12, sha()),
            FileMeta("", "", 0, sha()), FileMeta("x.bin", "application/octet-stream", Int.MAX_VALUE, sha()),
        )
        val msgs = files.mapIndexed { i, f -> msg("f$i", if (i % 2 == 0) ann else me, f.name, 30 - i, file = f) }
        chat(base.copy(messages = mapOf(ann to msgs)))
    }

    @Test
    fun fileTransfersInProgressIncludingBrokenValues() = snapshot {
        val files = (0..5).map { FileMeta("f$it.mp4", "video/mp4", 17_000_000, sha()) }
        val msgs = files.mapIndexed { i, f -> msg("t$i", if (i % 2 == 0) ann else me, f.name, 10 - i, DeliveryState.SENT, file = f) }
        val progress = mapOf("t0" to 0f, "t1" to 0.5f, "t2" to 1f, "t3" to Float.NaN, "t4" to Float.POSITIVE_INFINITY, "t5" to -3f)
        chat(base.copy(messages = mapOf(ann to msgs), transfers = progress))
    }

    @Test
    fun awkwardText() = snapshot {
        val long = "word ".repeat(300)
        val unbroken = "A".repeat(500)
        val msgs = listOf(
            msg("1", ann, long, 50), msg("2", me, unbroken, 49), msg("3", ann, "😀", 48), msg("4", me, "😀😀😀😀😀😀😀😀😀😀😀😀", 47),
            msg("5", ann, "مرحبا، كيف حالك اليوم؟ سأراك في السابعة", 46), msg("6", me, "שלום, מה שלומך? Hello שלום", 45),
            msg("7", ann, "https://example.com/" + "a/".repeat(80), 44), msg("8", me, "", 43),
            msg("9", ann, "line one\nline two\n\n\nline five", 42), msg("10", me, "Zalgo: Z̷̧̛͓͎̩a̸͈̪̅l̷̰̈g̵̙͒o̷̠̍", 41),
            msg("11", ann, "message that was removed", 40, deleted = true), msg("12", me, "failed one", 39, DeliveryState.FAILED),
            msg("13", me, "queued one", 38, DeliveryState.QUEUED),
        )
        chat(base.copy(messages = mapOf(ann to msgs)), dark = false)
    }

    @Test
    fun aHugeChat() = snapshot {
        val msgs = (1..800).map { msg("m$it", if (it % 3 == 0) me else ann, "Message number $it, with a little text in it.", 900 - it) }
        chat(base.copy(messages = mapOf(ann to msgs)))
    }

    @Test
    fun chatWithAnUnreachableFriendAndANotice() = snapshot {
        chat(
            base.copy(
                contacts = listOf(friend.copy(link = LinkStatus.OFFLINE)),
                chats = base.chats.map { it.copy(link = LinkStatus.OFFLINE) },
                messages = mapOf(ann to listOf(msg("1", me, "are you there?", 5, DeliveryState.QUEUED))),
                notice = "Could not reach Ann. Your message will wait until they are online.",
            ),
        )
    }

    // ---- home ----

    @Composable
    private fun home(state: ChatState, dark: Boolean = true) = DuoChatTheme(AppSettings(theme = if (dark) "dark" else "light")) {
        HomeScreen(state = state, onOpenChat = {}, onAddFriend = {}, onNewGroup = {}, onChannels = {}, onOpenSettings = {}, onClearNotice = {})
    }

    @Test
    fun homeWithRequestsAndANotice() = snapshot {
        home(base.copy(requests = listOf(InviteRequest("new-uid", "New Person", "12345 67890 12345 67890"), InviteRequest("n2", "", "1")), notice = "Something to know."))
    }

    @Test
    fun homeWithHundredsOfChats() = snapshot {
        home(base.copy(chats = (1..400).map { ChatSummary("c$it", it % 5 == 0, "Chat number $it", "last message $it", now - it * 600_000L, it % 7, LinkStatus.CONNECTED, "Connected") }), dark = false)
    }

    // ---- settings in every mode ----

    @Composable
    private fun settings(s: AppSettings, state: ChatState = base) = DuoChatTheme(s) {
        SettingsDialog(
            state = state, settings = s, onDismiss = {}, onRequestNotifications = {}, onUpdateSettings = {},
            onClearLocalData = {}, onOpenManual = {}, onOpenNuke = {},
            insight = { kind, _ -> if (kind == "checkup") """[{"id":"lock","label":"App lock is on","ok":true,"hint":""},{"id":"previews","label":"Message previews are off","ok":false,"hint":"Turn them off"}]""" else "[]" },
        )
    }

    @Test fun settingsAllDefaultsDark() = snapshot { settings(AppSettings(theme = "dark")) }
    @Test fun settingsAdvancedDark() = snapshot { settings(AppSettings(theme = "dark", advanced = true)) }
    @Test fun settingsPanicAndLockOff() = snapshot { settings(AppSettings(theme = "light", advanced = true, panicWipe = true, appLock = false)) }
    @Test fun settingsWithManyDevicesAndRequests() = snapshot {
        settings(AppSettings(theme = "dark", advanced = true), base.copy(requests = listOf(InviteRequest("r", "Someone", "1 2 3"))))
    }

    // ---- dialogs ----

    @Test fun nukeDialog() = snapshot {
        DuoChatTheme(AppSettings(theme = "dark")) { NukeDialog(onDismiss = {}, onRun = {}, report = null, onDone = {}) }
    }

    @Test fun eraseNeedsOneExplicitConfirmation() {
        var requests = 0
        snapshot {
            DuoChatTheme(AppSettings(theme = "dark")) {
                NukeDialog(onDismiss = {}, onRun = { requests++ }, report = null, onDone = {})
            }
        }
        org.junit.Assert.assertEquals(0, requests)
        compose.onNodeWithText("Erase now").assertIsEnabled().performClick()
        org.junit.Assert.assertEquals(1, requests)
    }

    @Test fun restoredReportDoesNotPromptToEraseAgain() {
        val report = KillSwitchReport(KillSwitchScope.APPLICATION, KillSwitchMode.LOCAL_ONLY, 1L, 2L)
        snapshot {
            DuoChatTheme(AppSettings(theme = "dark")) {
                NukeDialog(onDismiss = {}, onRun = { error("Unexpected erase") }, report = report, onDone = {})
            }
        }
        compose.onNodeWithText("Erase now").assertDoesNotExist()
    }

    @Test fun manualConnectDialog() = snapshot {
        DuoChatTheme(AppSettings(theme = "dark")) {
            ManualConnectDialog(state = base, onDismiss = {}, onConfirmPeer = {}, onCreateOffer = {}, onApplyAnswer = { _, _ -> }, onAcceptOffer = { _, _ -> })
        }
    }

    @Test fun linkHostDialog() = snapshot {
        DuoChatTheme(AppSettings(theme = "dark")) { LinkHostDialog(state = base, onStart = {}, onScanned = { _, _ -> }, onConfirm = {}, onCancel = {}, onClose = {}) }
    }

    @Test fun linkJoin() = snapshot {
        DuoChatTheme(AppSettings(theme = "light")) {
            LinkJoinContent(state = base, onJoin = { _, _, _ -> }, onStartScanOffer = { _, _ -> }, onSubmitLinkCode = { _, _ -> }, onCancel = {}, onLinked = {}, onBack = {})
        }
    }

    @Test fun updateDialog() = snapshot {
        DuoChatTheme(AppSettings(theme = "dark")) { UpdateDialog(UpdateInfo(46, "0.1.46", "https://x/", "0".repeat(64)), onLater = {}) }
    }

    @Test fun fatalScreen() = snapshot {
        DuoChatTheme(AppSettings(theme = "dark")) { FatalScreen("The chat engine could not start. ".repeat(12), onRetry = {}) }
    }
}
