package com.duochat.app.notifications

import android.Manifest
import android.app.Application
import android.app.NotificationManager
import androidx.core.app.NotificationCompat
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.duochat.app.R
import com.duochat.app.data.AppSettings
import com.duochat.app.engine.IncomingNotice
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(AndroidJUnit4::class)
@Config(sdk = [35], application = Application::class)
class DuoNotificationsTest {
    @Test fun messagesStackPerChatAndHiddenPreviewsRedactOlderLines() {
        val app = ApplicationProvider.getApplicationContext<Application>()
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val manager = app.getSystemService(NotificationManager::class.java)
        val settings = AppSettings(notificationsEnabled = true, notificationPreviews = true, appLock = false)
        fun notify(id: String, conversation: String, text: String, prefs: AppSettings = settings) =
            DuoNotifications.showNotice(app, IncomingNotice(id, conversation, conversation, text), prefs)

        notify("one", "Alice", "First message")
        notify("two", "Alice", "Second message")
        notify("three", "Bob", "Different chat")
        val active = manager.activeNotifications
        assertEquals(2, active.size)
        val alice = active.single { it.tag == "chat:Alice" }.notification
        assertEquals(R.drawable.ic_notification, alice.smallIcon.resId)
        assertNotNull(alice.getLargeIcon())
        fun lines() = NotificationCompat.MessagingStyle.extractMessagingStyleFromNotification(
            manager.activeNotifications.single { it.tag == "chat:Alice" }.notification,
        )!!.messages.map { it.text.toString() }
        assertEquals(listOf("First message", "Second message"), lines())

        notify("four", "Alice", "New private message", settings.copy(notificationPreviews = false))
        assertEquals(List(3) { "Open PrivCord to read it." }, lines())
        assertEquals(2, manager.activeNotifications.size)
    }

    @Test fun changingPrivacyImmediatelyClearsExistingMessagePreviews() {
        val app = ApplicationProvider.getApplicationContext<Application>()
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val manager = app.getSystemService(NotificationManager::class.java)
        val settings = AppSettings(notificationsEnabled = true, notificationPreviews = true, appLock = false)
        DuoNotifications.showNotice(app, IncomingNotice("one", "Alice", "Alice", "Private text"), settings)
        DuoNotifications.showNotice(app, IncomingNotice("friend", "", "Friend request", "Open PrivCord", isMessage = false), settings)
        assertEquals(2, manager.activeNotifications.size)

        val locked = settings.copy(appLock = true)
        DuoNotifications.reconcilePrivacy(app, settings, locked)
        assertEquals(listOf("event:friend"), manager.activeNotifications.map { it.tag })

        DuoNotifications.reconcilePrivacy(app, locked, locked.copy(notificationsEnabled = false))
        assertEquals(0, manager.activeNotifications.size)
    }

    @Test fun aSettledFriendRequestLeavesTheShadeAndChatsStay() {
        val app = ApplicationProvider.getApplicationContext<Application>()
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val manager = app.getSystemService(NotificationManager::class.java)
        val settings = AppSettings(notificationsEnabled = true, notificationPreviews = true, appLock = false)
        DuoNotifications.showNotice(app, IncomingNotice("one", "Alice", "Alice", "Hello"), settings)
        DuoNotifications.showNotice(app, IncomingNotice("request-bob", "", "Bob wants to add you", "Open PrivCord", isMessage = false), settings)

        DuoNotifications.clearEvent(app, "request-bob")
        assertEquals(listOf("chat:Alice"), manager.activeNotifications.map { it.tag })
    }
}
