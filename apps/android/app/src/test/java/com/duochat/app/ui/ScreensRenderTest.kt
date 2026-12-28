package com.duochat.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Density
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.duochat.app.data.AppSettings
import com.duochat.app.data.ChatMessage
import com.duochat.app.data.ChatState
import com.duochat.app.data.ChatSummary
import com.duochat.app.data.ContactTrust
import com.duochat.app.data.ContactView
import com.duochat.app.data.DeliveryState
import com.duochat.app.data.EnginePhase
import com.duochat.app.data.LinkStatus
import com.duochat.app.data.ReplyRef
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * Renders the main screens (home, a chat in both themes, a group chat, an empty chat, Add friend) on the JVM with
 * Robolectric and the Compose test rule, so a screen that crashes while composing, measuring or laying out fails the build
 * (pixels are not drawn: that needs Robolectric's native graphics mode, which CI runners do not have).
 */
@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.LEGACY)
@Config(sdk = [35], qualifiers = "w393dp-h851dp-xxhdpi", application = android.app.Application::class)
open class ScreensRenderTest {
    @get:Rule
    val compose = createComposeRule()

    /** System font scale (Settings > Display > Font size) for this run. */
    open val fontScale = 1.0f

    /** Shows [content] and lets a few frames run (without waiting for idle: some screens animate forever). */
    private fun snapshot(scale: Float = fontScale, content: @Composable () -> Unit) {
        compose.mainClock.autoAdvance = false
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(density.density, scale)) { content() }
        }
        compose.mainClock.advanceTimeBy(400)
        assertNoNanProgress()
    }

    /**
     * Android's content capture and accessibility services read every progress bar's value when a screen appears; a NaN
     * there throws "current must not be NaN" and takes the app down (it did, from an empty privacy checkup). Robolectric
     * has no such service, so look at the values ourselves, on every screen of every device size.
     */
    private fun assertNoNanProgress() {
        val bad = compose.onAllNodes(androidx.compose.ui.test.SemanticsMatcher.keyIsDefined(androidx.compose.ui.semantics.SemanticsProperties.ProgressBarRangeInfo), useUnmergedTree = true)
            .fetchSemanticsNodes()
            .map { it.config[androidx.compose.ui.semantics.SemanticsProperties.ProgressBarRangeInfo] }
            .filter { !it.current.isFinite() }
        org.junit.Assert.assertTrue("progress bars with a non-finite value: $bad", bad.isEmpty())
    }

    private val me = "me-uid"
    private val ann = "ann-uid"
    private val now = System.currentTimeMillis()

    private fun msg(id: String, from: String, text: String, minsAgo: Int, state: DeliveryState = DeliveryState.READ, reply: ReplyRef? = null, reactions: Map<String, String> = emptyMap()) =
        ChatMessage(
            messageId = id, clientMessageId = id, senderId = from, text = text,
            clientCreatedAt = now - minsAgo * 60_000L, deliveryState = state, conversationId = ann,
            replyTo = reply, reactions = reactions,
        )

    private val state = ChatState(
        phase = EnginePhase.READY,
        uid = me,
        contacts = listOf(
            ContactView(ann, "Ann Lee", ContactTrust.VERIFIED, null, true, LinkStatus.CONNECTED, null, "1"),
        ),
        chats = listOf(
            ChatSummary(ann, false, "Ann Lee", "See you at 7 then 👋", now - 2 * 60_000L, 3, LinkStatus.CONNECTED, "Connected"),
            ChatSummary("g1", true, "Weekend trip", "Sam: I booked the cabin", now - 26 * 3_600_000L, 0, LinkStatus.CONNECTED, "4 members"),
            ChatSummary("b", false, "Ben Carter", "Thanks!", now - 4 * 86_400_000L, 0, LinkStatus.OFFLINE, "Waiting"),
            ChatSummary("c", false, "Cat with a really quite long name that should be cut", null, 0, 0, LinkStatus.CONNECTING, "Connecting…"),
        ),
        messages = mapOf(
            ann to listOf(
                msg("1", ann, "Hey! Are we still on for dinner tonight?", 130),
                msg("2", ann, "I can book the place by the river", 129),
                msg("3", me, "Yes! The river place sounds great", 120),
                msg("4", me, "7 o'clock?", 119, reactions = mapOf(ann to "👍")),
                msg("5", ann, "Perfect, booking now. It is usually busy on Fridays so this might take a minute, but I will let you know as soon as it's confirmed.", 20),
                msg("6", me, "Great, see you there", 3, DeliveryState.DELIVERED, reply = ReplyRef("5", ann, "Perfect, booking now")),
                msg("7", ann, "See you at 7 then 👋", 2),
                msg("8", me, "On my way", 1, DeliveryState.FAILED),
            ),
        ),
    )

    private val group = com.duochat.app.data.GroupView(
        groupId = "g1", name = "Weekend trip",
        members = listOf(
            com.duochat.app.data.MemberView(me, "You", true, true, null, null, null),
            com.duochat.app.data.MemberView(ann, "Ann Lee", false, false, null, ContactTrust.VERIFIED, LinkStatus.CONNECTED, true),
            com.duochat.app.data.MemberView("sam", "Sam Ortiz", false, false, "Ann Lee", ContactTrust.INTRODUCED, LinkStatus.CONNECTED),
        ),
        iAmMember = true, iAmAdmin = true, exitNote = null, connectedCount = 2,
    )

    private val groupState = state.copy(
        groups = listOf(group),
        messages = mapOf(
            "g1" to listOf(
                msg("g1", ann, "Who is driving on Saturday?", 60).copy(conversationId = "g1"),
                msg("g2", "sam", "I can take four people", 58).copy(conversationId = "g1"),
                msg("g3", "sam", "Leaving at 9 sharp", 57).copy(conversationId = "g1"),
                msg("g4", me, "Count me in 🙌", 50).copy(conversationId = "g1"),
                msg("g5", ann, "Same here", 49).copy(conversationId = "g1"),
            ),
        ),
    )

    @Test
    fun groupChat() = snapshot {
        androidx.compose.runtime.CompositionLocalProvider(
            androidx.activity.compose.LocalActivityResultRegistryOwner provides registryOwner,
        ) {
            DuoChatTheme(AppSettings(theme = "dark")) {
                ChatScreen(
                    state = groupState, conversationId = "g1", muteUntil = 0L, archived = false, onBack = {},
                    onSend = { _, _, _ -> }, onSendFile = { _, _, _, _, _ -> }, loadFile = { null },
                    onRetry = ::noop1, onClearNotice = {}, onOpenDetails = {}, onVerify = {}, onMuteUntil = {}, onSetArchived = {},
                    onClearChat = {}, onConnectBluetooth = {}, onLeaveChannel = {}, onMuteSender = ::noop1,
                )
            }
        }
    }

    @Test
    fun addFriend() = snapshot {
        androidx.compose.runtime.CompositionLocalProvider(
            androidx.activity.compose.LocalActivityResultRegistryOwner provides registryOwner,
        ) {
            DuoChatTheme(AppSettings(theme = "dark")) {
                AddFriendScreen(
                    state = state.copy(invite = com.duochat.app.data.ActiveInvite("water because surface fat worth sudden", now + 900_000)),
                    ownCard = { "DUOID1:eyJ2IjoxfQ" }, addState = AppViewModel.FriendAdd(), onAdd = {}, onDismissAdd = {}, onCreateInvite = {}, onRetryAnswer = {},
                    onCloseInvite = {}, onClearAnswer = {}, onChecked = {}, onBack = {}, onOpenChat = {},
                )
            }
        }
    }

    @Test
    fun emptyChat() = snapshot {
        androidx.compose.runtime.CompositionLocalProvider(
            androidx.activity.compose.LocalActivityResultRegistryOwner provides registryOwner,
        ) {
            DuoChatTheme(AppSettings(theme = "dark")) {
                ChatScreen(
                    state = state.copy(messages = emptyMap()), conversationId = ann, muteUntil = 0L, archived = false, onBack = {},
                    onSend = { _, _, _ -> }, onSendFile = { _, _, _, _, _ -> }, loadFile = { null },
                    onRetry = ::noop1, onClearNotice = {}, onOpenDetails = {}, onVerify = {}, onMuteUntil = {}, onSetArchived = {},
                    onClearChat = {}, onConnectBluetooth = {}, onLeaveChannel = {}, onMuteSender = ::noop1,
                )
            }
        }
    }

    private fun noop1(@Suppress("UNUSED_PARAMETER") a: String) = Unit

    @Test
    fun home() = snapshot {
        DuoChatTheme(AppSettings(theme = "dark")) {
            HomeScreen(state = state, onOpenChat = {}, onAddFriend = {}, onNewGroup = {}, onChannels = {}, onOpenSettings = {}, onClearNotice = {})
        }
    }

    @Test
    fun theUnreadFilterShowsOnlyChatsWithNewMessages() {
        snapshot {
            DuoChatTheme(AppSettings(theme = "dark")) {
                HomeScreen(state = state, onOpenChat = {}, onAddFriend = {}, onNewGroup = {}, onChannels = {}, onOpenSettings = {}, onClearNotice = {})
            }
        }
        fun indexOf(id: String): Int {
            val indexForKey = compose.onNodeWithContentDescription("Chat list")
                .fetchSemanticsNode().config[SemanticsProperties.IndexForKey]
            return compose.runOnIdle { indexForKey(id) }
        }
        org.junit.Assert.assertTrue(indexOf("b") >= 0)
        compose.onNodeWithText("Unread").performClick()
        compose.mainClock.advanceTimeBy(400)
        org.junit.Assert.assertTrue(indexOf(ann) >= 0)
        org.junit.Assert.assertEquals(-1, indexOf("b"))
    }

    @Test
    fun holdingAChatOffersActionsWithoutOpeningItAndConfirmsDeletion() {
        val actions = mutableListOf<String>()
        snapshot {
            DuoChatTheme(AppSettings(theme = "dark")) {
                HomeScreen(state = state, onOpenChat = { actions += "open" }, onAddFriend = {}, onNewGroup = {},
                    onChannels = {}, onOpenSettings = {}, onClearNotice = {},
                    onTogglePin = { actions += "pin:$it" }, onMarkRead = { actions += "read:$it" },
                    onMuteUntil = { id, until -> actions += "mute:$id:$until" },
                    onSetArchived = { id, archived -> actions += "archive:$id:$archived" },
                    onClearChat = { actions += "delete:$it" })
            }
        }
        compose.mainClock.autoAdvance = true
        fun hold() {
            compose.onNodeWithText("Ann Lee").performSemanticsAction(SemanticsActions.OnLongClick) { it() }
            compose.waitForIdle()
        }
        fun choose(label: String) {
            compose.onNodeWithText(label).performSemanticsAction(SemanticsActions.OnClick) { it() }
            compose.waitForIdle()
        }
        hold()
        choose("Mute")
        hold()
        choose("Pin")
        hold()
        choose("Mark as read")
        hold()
        choose("Archive")
        hold()
        choose("Delete chat history")
        org.junit.Assert.assertEquals(listOf("mute:$ann:${com.duochat.app.data.MUTE_FOREVER}", "pin:$ann", "read:$ann", "archive:$ann:true"), actions)
        choose("Delete history")
        org.junit.Assert.assertEquals("delete:$ann", actions.last())
    }

    @Test
    fun homeLight() = snapshot {
        DuoChatTheme(AppSettings(theme = "light")) {
            HomeScreen(state = state, onOpenChat = {}, onAddFriend = {}, onNewGroup = {}, onChannels = {}, onOpenSettings = {}, onClearNotice = {})
        }
    }

    @Test
    fun homeEmpty() = snapshot {
        DuoChatTheme(AppSettings(theme = "light")) {
            HomeScreen(state = state.copy(chats = emptyList()), onOpenChat = {}, onAddFriend = {}, onNewGroup = {}, onChannels = {}, onOpenSettings = {}, onClearNotice = {})
        }
    }

    @Test
    fun nearbyBitChatIsReachableOnlyFromTheBitChatTab() {
        val chats = mutableStateOf(state.chats)
        var opens = 0
        snapshot {
            DuoChatTheme(AppSettings(theme = "light")) {
                HomeScreen(
                    state = state.copy(chats = chats.value),
                    onOpenChat = {}, onAddFriend = {}, onNewGroup = {}, onChannels = {},
                    onOpenSettings = {}, onClearNotice = {}, onNearbyBitChat = { opens++ },
                )
            }
        }
        compose.mainClock.autoAdvance = true
        compose.onNodeWithText("Open Nearby BitChat").assertDoesNotExist()
        compose.onNodeWithText("BitChat").performClick()
        compose.onNodeWithText("Open Nearby BitChat").performClick()
        compose.runOnIdle {
            org.junit.Assert.assertEquals(1, opens)
            chats.value = emptyList()
        }
        compose.onNodeWithText("PrivCord").performClick()
        compose.onNodeWithText("Open Nearby BitChat").assertDoesNotExist()
        compose.onNodeWithText("BitChat").performClick()
        compose.onNodeWithText("Open Nearby BitChat").performClick()
        compose.runOnIdle { org.junit.Assert.assertEquals(2, opens) }
    }

    @Test
    fun savedBitChatPeersOpenDirectlyFromTheBitChatTab() {
        val id = "0123456789abcdef"
        var opened: String? = null
        snapshot {
            DuoChatTheme(AppSettings(theme = "light")) {
                HomeScreen(
                    state = state.copy(chats = emptyList()),
                    onOpenChat = {}, onAddFriend = {}, onNewGroup = {}, onChannels = {},
                    onOpenSettings = {}, onClearNotice = {},
                    bitChatPeers = mapOf(id to "BitChat Alex"),
                    onOpenBitChatPeer = { opened = it },
                )
            }
        }
        compose.mainClock.autoAdvance = true
        compose.onNodeWithText("BitChat Alex").assertDoesNotExist()
        compose.onNodeWithText("BitChat").performClick()
        compose.onNodeWithContentDescription("BitChat contact").assertExists()
        compose.onNodeWithText("BitChat Alex").performClick()
        compose.runOnIdle { org.junit.Assert.assertEquals(id, opened) }
    }

    @Test
    fun mainChatsCanShowEachNetworkSeparately() {
        snapshot {
            DuoChatTheme(AppSettings(theme = "light")) {
                HomeScreen(
                    state = state,
                    onOpenChat = {}, onAddFriend = {}, onNewGroup = {}, onChannels = {},
                    onOpenSettings = {}, onClearNotice = {},
                    bitChatPeers = mapOf("0123456789abcdef" to "BitChat Alex"),
                    onNearbyBitChat = {},
                )
            }
        }
        compose.mainClock.autoAdvance = true
        compose.onNodeWithText("PrivCord").performClick()
        compose.onNodeWithText("Ann Lee").assertExists()
        compose.onNodeWithText("BitChat Alex").assertDoesNotExist()

        compose.onNodeWithText("BitChat").performClick()
        compose.onNodeWithText("Ann Lee").assertDoesNotExist()
        compose.onNodeWithText("BitChat Alex").assertExists()
        compose.onNodeWithText("Open Nearby BitChat").assertExists()

        compose.onNodeWithText("Matrix").performClick()
        compose.onNodeWithText("Your current connection or privacy settings pause Matrix.").assertExists()
        compose.onNodeWithText("BitChat Alex").assertDoesNotExist()

        compose.onNodeWithText("All chats").assertDoesNotExist()
        compose.onNodeWithText("PrivCord").performClick()
        compose.onNodeWithText("Ann Lee").assertExists()
        compose.onNodeWithText("BitChat Alex").assertDoesNotExist()
    }

    @Test
    fun disablingTheSelectedNetworkReturnsToPrivCord() {
        val selected = mutableStateOf(ChatNetwork.BITCHAT)
        val enabled = mutableStateOf(ChatNetwork.entries.toList())
        snapshot {
            DuoChatTheme(AppSettings(theme = "light")) {
                HomeScreen(
                    state = state,
                    onOpenChat = {}, onAddFriend = {}, onNewGroup = {}, onChannels = {},
                    onOpenSettings = {}, onClearNotice = {}, onNearbyBitChat = {},
                    bitChatPeers = mapOf("0123456789abcdef" to "BitChat Alex"),
                    enabledNetworks = enabled.value, networkState = selected,
                )
            }
        }
        compose.mainClock.autoAdvance = true
        compose.onNodeWithText("BitChat Alex").assertExists()
        compose.runOnIdle { enabled.value = listOf(ChatNetwork.PRIVCORD) }
        compose.onNodeWithText("Ann Lee").assertExists()
        compose.onNodeWithText("BitChat").assertDoesNotExist()
        compose.onNodeWithText("Matrix").assertDoesNotExist()
        compose.onNodeWithText("BitChat Alex").assertDoesNotExist()
        compose.runOnIdle { org.junit.Assert.assertEquals(ChatNetwork.PRIVCORD, selected.value) }
    }

    @Test
    fun chatNetworkSwitchesUpdateSettingsIndependently() {
        val settings = mutableStateOf(AppSettings())
        snapshot {
            DuoChatTheme(settings.value) {
                settingsDialog(settings.value) { change -> settings.value = settings.value.change() }
            }
        }
        compose.mainClock.autoAdvance = true
        compose.onNodeWithText("Chat networks").performScrollTo().performClick()
        compose.onNodeWithText("BitChat", substring = true).performClick()
        compose.runOnIdle {
            org.junit.Assert.assertFalse(settings.value.bitChatEnabled)
            org.junit.Assert.assertTrue(settings.value.matrixEnabled)
        }
        compose.onNodeWithText("Matrix", substring = true).performClick()
        compose.runOnIdle { org.junit.Assert.assertFalse(settings.value.matrixEnabled) }
    }

    @Test
    fun bitChatGroupCreationConfirmsANameAndSelectedPeer() {
        val peer = "0123456789abcdef"
        var created: Pair<String, List<String>>? = null
        val peers = mapOf(peer to "Alice")
        val draft = BitChatGroupDraft()
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(density.density, fontScale)) {
                DuoChatTheme(AppSettings(theme = "dark")) {
                    androidx.compose.foundation.layout.Column {
                        BitChatCreateGroupFields(draft, peers, false)
                        BitChatCreateGroupAction(draft, peers, false) { name, selected ->
                            created = name to selected
                        }
                    }
                }
            }
        }
        compose.onNodeWithText("Create group").assertIsNotEnabled()
        compose.runOnIdle { draft.name = "Night route" }
        compose.onNodeWithText("Create group").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Invite peer $peer").performClick()
        compose.onNodeWithText("Create group").performClick()
        compose.runOnIdle { org.junit.Assert.assertEquals("Night route" to listOf(peer), created) }
    }

    @Test
    fun bitChatGroupInviteNeedsExplicitConfirmationAndRejectsStaleSelection() {
        val invite = uniffi.privcord_ffi.BitChatGroupInvite(
            uniffi.privcord_ffi.BitChatGroup("0123456789abcdef0123456789abcdef", "Night route", 3u),
            "0123456789abcdef",
            "invite-token",
        )
        val current = androidx.compose.runtime.mutableStateOf(true)
        var accepted = 0
        snapshot {
            DuoChatTheme(AppSettings(theme = "dark")) {
                BitChatInviteDialog(invite, "Alice", false, current.value, {}, { accepted++ })
            }
        }
        compose.mainClock.autoAdvance = true
        compose.onNodeWithText("Join Night route?").assertExists()
        compose.onNodeWithText("Invited by Alice · 3 members").assertExists()
        compose.runOnIdle { org.junit.Assert.assertEquals(0, accepted) }
        compose.onNodeWithText("Accept invite").performClick()
        compose.runOnIdle {
            org.junit.Assert.assertEquals(1, accepted)
            current.value = false
        }
        compose.onNodeWithText("Accept invite").assertIsNotEnabled()
    }

    @Test
    fun nearbyBitChatExplainsRestrictedModeAndLinksToSettings() {
        var opens = 0
        snapshot {
            DuoChatTheme(AppSettings(theme = "dark")) {
                BitChatScreen(
                    allowed = { false },
                    displayName = "Alex",
                    restriction = "This connection mode disables Nearby BitChat.",
                    onOpenSettings = { opens++ },
                    onBack = {},
                )
            }
        }
        compose.mainClock.autoAdvance = true
        compose.onNodeWithText("This connection mode disables Nearby BitChat.").assertExists()
        compose.onNodeWithText("Join nearby room").assertDoesNotExist()
        compose.onNodeWithText("Open settings").performClick()
        compose.runOnIdle { org.junit.Assert.assertEquals(1, opens) }
    }

    @Test
    fun onboarding() = snapshot {
        DuoChatTheme(AppSettings(theme = "light")) { OnboardingScreen(onCreate = { _, _, _ -> }) }
    }

    @Test
    fun onboardingDark() = snapshot {
        DuoChatTheme(AppSettings(theme = "dark")) { OnboardingScreen(onCreate = { _, _, _ -> }) }
    }

    @Test
    fun lock() = snapshot {
        DuoChatTheme(AppSettings(theme = "dark")) { LockScreen(onUnlocked = {}) }
    }

    @Test
    fun loading() = snapshot {
        DuoChatTheme(AppSettings(theme = "light")) { LoadingScreen("Opening your chats") }
    }

    @Test
    fun newGroup() = snapshot {
        DuoChatTheme(AppSettings(theme = "light")) {
            NewGroupScreen(state = groupState, onCreate = { _, _, _ -> }, onBack = {}, onCreated = {})
        }
    }

    @Test
    fun groupDetails() = snapshot {
        DuoChatTheme(AppSettings(theme = "dark")) {
            GroupDetailsScreen(
                state = groupState, groupId = "g1", onBack = {}, onAddMembers = { _, _ -> }, onRemove = { _, _ -> },
                onRename = { _, _ -> }, onLeave = {}, onVerify = {}, onMessage = {}, onRequestChat = {}, onLeft = {},
            )
        }
    }

    /** Settings, opened before the checkup and other lookups have answered (the first frame the crash report came from). */
    @Test
    fun settings() = snapshot {
        DuoChatTheme(AppSettings(theme = "dark")) { settingsDialog(AppSettings(theme = "dark")) }
    }

    @Test
    fun settingsAdvancedLight() = snapshot {
        DuoChatTheme(AppSettings(theme = "light")) { settingsDialog(AppSettings(theme = "light")) }
    }

    @Test
    fun colorThemePickerShowsActivePaletteAndPreservesClassicControls() {
        val current = mutableStateOf(AppSettings(theme = "dark"))
        compose.setContent {
            DuoChatTheme(current.value) {
                settingsDialog(current.value) { update -> current.value = current.value.update() }
            }
        }

        compose.onNodeWithText("Appearance").performScrollTo().performClick()
        val picker = compose.onNodeWithText("Color theme")
        compose.onNodeWithText("Midnight").assertDoesNotExist()
        compose.onNodeWithText("Accent color").assertExists()
        picker.performScrollTo().performClick()
        compose.onNodeWithText("Next").performClick()
        compose.onNodeWithText("Page 2 of", substring = true).assertExists()
        compose.onNodeWithContentDescription("Previous themes").performClick()
        compose.onNodeWithText("Midnight").performScrollTo().performClick()
        compose.onNodeWithText("Midnight").assertExists()
        compose.onNodeWithText("Accent color").assertDoesNotExist()

        picker.performScrollTo().performClick()
        compose.onNode(hasText("Midnight") and isSelected()).assertExists()
        compose.onNodeWithText("PrivCord").performScrollTo().performClick()
        compose.onNodeWithText("Accent color").assertExists()
    }

    @Composable
    private fun settingsDialog(settings: AppSettings, onUpdate: (AppSettings.() -> AppSettings) -> Unit = {}) = SettingsDialog(
        state = state, settings = settings, onDismiss = {}, onRequestNotifications = {}, onUpdateSettings = onUpdate,
        onClearLocalData = {}, onOpenManual = {}, onOpenNuke = {},
    )

    @Test
    fun chatDark() = snapshot { chat(AppSettings(theme = "dark")) }

    @Test
    fun chatLight() = snapshot { chat(AppSettings(theme = "light")) }

    /** Larger system font (Settings > Display > Font size): nothing may be cut off or overlap. */
    @Test
    fun chatLargeText() {
        snapshot(1.3f) { chat(AppSettings(theme = "dark")) }
    }

    @Test
    fun homeLargeText() {
        snapshot(1.3f) {
            DuoChatTheme(AppSettings(theme = "dark")) {
                HomeScreen(state = state, onOpenChat = {}, onAddFriend = {}, onNewGroup = {}, onChannels = {}, onOpenSettings = {}, onClearNotice = {})
            }
        }
    }

    private val registryOwner = object : androidx.activity.result.ActivityResultRegistryOwner {
        override val activityResultRegistry = object : androidx.activity.result.ActivityResultRegistry() {
            override fun <I, O> onLaunch(
                requestCode: Int,
                contract: androidx.activity.result.contract.ActivityResultContract<I, O>,
                input: I,
                options: androidx.core.app.ActivityOptionsCompat?,
            ) = Unit
        }
    }

    @Composable
    private fun chat(settings: AppSettings) {
        androidx.compose.runtime.CompositionLocalProvider(
            androidx.activity.compose.LocalActivityResultRegistryOwner provides registryOwner,
        ) { chatInner(settings) }
    }

    @Composable
    private fun chatInner(settings: AppSettings) {
        DuoChatTheme(settings) {
            ChatScreen(
                state = state, conversationId = ann, muteUntil = 0L, archived = false, onBack = {},
                onSend = { _, _, _ -> }, onSendFile = { _, _, _, _, _ -> }, loadFile = { null },
                onRetry = ::noop1, onClearNotice = {}, onOpenDetails = {}, onVerify = {}, onMuteUntil = {}, onSetArchived = {},
                onClearChat = {}, onConnectBluetooth = {}, onLeaveChannel = {}, onMuteSender = ::noop1,
            )
        }
    }
}
