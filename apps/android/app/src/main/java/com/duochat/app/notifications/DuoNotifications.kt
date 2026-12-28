package com.duochat.app.notifications

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.RemoteInput
import androidx.core.app.Person
import androidx.core.content.ContextCompat
import com.duochat.app.MainActivity
import com.duochat.app.R
import com.duochat.app.data.AppSettings
import com.duochat.app.engine.IncomingNotice
import java.util.UUID

object DuoNotifications {
    const val CHANNEL_ID = "messages"
    private const val CHAT_NOTIFICATION_ID = 1
    private const val MAX_MESSAGES = 6
    private const val LAST_MESSAGE_KEY = "com.duochat.app.notification.latest"
    @Volatile private var brandIcon: Bitmap? = null

    fun brandIcon(context: Context): Bitmap? {
        brandIcon?.let { return it }
        return BitmapFactory.decodeResource(context.resources, R.drawable.app_icon)?.also { brandIcon = it }
    }

    private const val CHANNEL_NAME = "Messages"
    private const val CHANNEL_DESCRIPTION = "New private messages from your PrivCord contacts."

    fun ensureChannel(context: Context) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            CHANNEL_ID,
            CHANNEL_NAME,
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = CHANNEL_DESCRIPTION
        }
        manager.createNotificationChannel(channel)
    }

    /** The chat was read (or is on screen): take its notification out of the shade. */
    fun clear(context: Context, conversationId: String) {
        context.getSystemService(NotificationManager::class.java)?.cancel("chat:$conversationId", CHAT_NOTIFICATION_ID)
    }

    /** An event notice (a friend request) that is settled: take it out of the shade. */
    fun clearEvent(context: Context, id: String) {
        context.getSystemService(NotificationManager::class.java)?.cancel("event:$id", CHAT_NOTIFICATION_ID)
    }

    @Synchronized
    internal fun clearProfileNotices(context: Context) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        manager.activeNotifications.filter { it.tag != null && it.id == CHAT_NOTIFICATION_ID }
            .forEach { manager.cancel(it.tag, it.id) }
    }

    // When the phone catches up it hands over many messages at once: the first few make a sound, the rest arrive quietly.
    private val recentAlerts = ArrayDeque<Long>()
    private const val BURST_ALERTS = 3
    private const val BURST_WINDOW_MS = 10_000L

    private fun quietBurst(now: Long): Boolean {
        while (recentAlerts.isNotEmpty() && now - recentAlerts.first() > BURST_WINDOW_MS) recentAlerts.removeFirst()
        if (recentAlerts.size >= BURST_ALERTS) return true
        recentAlerts.addLast(now)
        return false
    }

    @Synchronized
    fun showNotice(context: Context, notice: IncomingNotice, settings: AppSettings) {
        if (!settings.notificationsEnabled) return
        if (
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) return
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        ensureChannel(context)
        val tag = if (notice.isMessage) "chat:${notice.conversationId}" else "event:${notice.id}"
        val latest = UUID.randomUUID().toString()
        val hidePreview = notice.isMessage && (!settings.notificationPreviews || settings.appLock)
        val body = if (hidePreview) "Open PrivCord to read it." else preview(notice.body)
        val notificationUri = Uri.Builder().scheme("privcord").authority("notification").appendPath(tag).build()
        val pendingIntent = PendingIntent.getActivity(
            context,
            tag.hashCode(),
            Intent(context, MainActivity::class.java).apply {
                data = notificationUri
                flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP
            },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val builder = NotificationCompat.Builder(context, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_notification)
            .setLargeIcon(brandIcon(context))
            .setContentTitle(notice.title)
            .setContentText(body)
            .setAutoCancel(true)
            .setContentIntent(pendingIntent)
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setSilent(notice.silent || quietBurst(android.os.SystemClock.elapsedRealtime()))
            .addExtras(android.os.Bundle().apply { putString(LAST_MESSAGE_KEY, latest) })
        if (notice.isMessage) {
            val previous = manager.activeNotifications.firstOrNull { it.tag == tag && it.id == CHAT_NOTIFICATION_ID }
            val style = NotificationCompat.MessagingStyle(Person.Builder().setName("You").build())
                .setConversationTitle(notice.title)
                .setGroupConversation(notice.conversationId != notice.senderId)
            val history = previous?.notification?.let(NotificationCompat.MessagingStyle::extractMessagingStyleFromNotification)
            history?.messages?.takeLast(MAX_MESSAGES - 1)?.forEach { message ->
                style.addMessage(if (hidePreview) body else message.text, message.timestamp, message.person)
            }
            val sender = Person.Builder().setName(notice.sender).setKey(notice.senderId).build()
            style.addMessage(body, System.currentTimeMillis(), sender)
            builder.setStyle(style)
            if (!settings.appLock && !notice.conversationId.startsWith("chan:")) {
                val reply = Intent(context, QuickReply::class.java).apply {
                    action = QuickReply.ACTION
                    data = notificationUri
                    setPackage(context.packageName)
                    putExtra(QuickReply.EXTRA_CONVERSATION, notice.conversationId)
                    putExtra(QuickReply.EXTRA_NOTIFICATION_TAG, tag)
                    putExtra(QuickReply.EXTRA_LATEST, latest)
                }
                val flags = PendingIntent.FLAG_UPDATE_CURRENT or
                    (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0)
                builder.addAction(
                    NotificationCompat.Action.Builder(
                        R.drawable.ic_notification,
                        "Reply",
                        PendingIntent.getBroadcast(context, CHAT_NOTIFICATION_ID, reply, flags),
                    )
                        .addRemoteInput(RemoteInput.Builder(QuickReply.KEY_TEXT).setLabel("Reply").build())
                        .setSemanticAction(NotificationCompat.Action.SEMANTIC_ACTION_REPLY)
                        .setShowsUserInterface(false)
                        .build(),
                )
            }
        } else {
            builder.setStyle(NotificationCompat.BigTextStyle().bigText(body))
        }
        try {
            NotificationManagerCompat.from(context).notify(tag, CHAT_NOTIFICATION_ID, builder.build())
        } catch (_: SecurityException) {
            // Notifications are best-effort.
        }
    }

    /** Remove previews already visible in Android's notification shade when privacy gets stricter. */
    @Synchronized
    fun reconcilePrivacy(context: Context, before: AppSettings, after: AppSettings) {
        val disabled = before.notificationsEnabled && !after.notificationsEnabled
        val hideMessages = (before.notificationPreviews && !after.notificationPreviews) ||
            (!before.appLock && after.appLock)
        if (!disabled && !hideMessages) return
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        for (notice in manager.activeNotifications) {
            val tag = notice.tag ?: continue
            if (notice.id == CHAT_NOTIFICATION_ID && (tag.startsWith("chat:") || disabled && tag.startsWith("event:"))) {
                manager.cancel(tag, CHAT_NOTIFICATION_ID)
            }
        }
    }

    @Synchronized
    fun dismissReply(context: Context, tag: String, latest: String) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        val active = manager.activeNotifications.firstOrNull { it.tag == tag && it.id == CHAT_NOTIFICATION_ID }
        if (active?.notification?.extras?.getString(LAST_MESSAGE_KEY) == latest) {
            manager.cancel(tag, CHAT_NOTIFICATION_ID)
        }
    }

    /** A reply from the notification could not be sent: post it again (which ends Android's spinner) with a note. */
    @Synchronized
    @Suppress("DEPRECATION")
    fun replyFailed(context: Context, tag: String, latest: String?) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        val active = manager.activeNotifications.firstOrNull { it.tag == tag && it.id == CHAT_NOTIFICATION_ID } ?: return
        if (latest == null || active.notification.extras?.getString(LAST_MESSAGE_KEY) != latest) return
        val note = "Reply not sent. Open PrivCord to try again."
        val builder = android.app.Notification.Builder.recoverBuilder(context, active.notification).setOnlyAlertOnce(true)
        val style = builder.style as? android.app.Notification.MessagingStyle
        // A null sender is this phone's own line in the conversation.
        if (style != null) style.addMessage(note, System.currentTimeMillis(), null as CharSequence?) else builder.setContentText(note)
        manager.notify(tag, CHAT_NOTIFICATION_ID, builder.build())
    }

    private fun preview(text: String): String {
        val single = text.replace(Regex("\\s+"), " ").trim()
        return if (single.length > 140) "${single.take(137)}…" else single
    }
}
