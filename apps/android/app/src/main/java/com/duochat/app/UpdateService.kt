package com.duochat.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import com.duochat.app.data.UpdateInfo
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

/**
 * Downloads an update in a foreground service, so it carries on when the person switches to another app (a plain
 * coroutine in the screen was stopped by Android within seconds). Progress goes to [UpdateSignal] (the screen) and to
 * a notification; when the installer needs the person's confirmation, [InstallResultReceiver] posts a tap-to-install one.
 */
open class UpdateService : Service() {
    // Lifecycle events and screen state share the main thread. AppUpdater moves network I/O to IO.
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var running = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Android kills the app unless startForeground() follows startForegroundService() within seconds, whatever else
        // happens, so this comes first and no early return may skip it.
        createChannel(this)
        val first = notification(-1)
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(NOTIFICATION_ID, first, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
            } else {
                startForeground(NOTIFICATION_ID, first)
            }
        } catch (_: Throwable) {
            // Refused: carry on as a plain download, which still works while the app stays open.
        }
        if (running) return START_NOT_STICKY
        if (UpdateSignal.installResult.awaitingConfirmation) {
            UpdateSignal.download.value = UpdateDownload(message = "Finish or cancel the pending installation first.")
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf(startId)
            return START_NOT_STICKY
        }
        val info = intent?.let {
            UpdateInfo(
                it.getIntExtra("code", 0), it.getStringExtra("name").orEmpty(),
                it.getStringExtra("url").orEmpty(), it.getStringExtra("sha").orEmpty(),
            )
        }
        if (info == null || info.url.isEmpty()) {
            UpdateSignal.download.value = UpdateDownload()
            stopSelf(startId)
            return START_NOT_STICKY
        }
        // One download at a time. This is the service's own flag: the screen sets UpdateSignal.download to busy before
        // it starts the service, so that cannot tell whether a download is really running. A second start while one
        // runs does nothing; the first keeps the service alive.
        running = true
        UpdateSignal.installResult.beginDownload()
        UpdateSignal.download.value = UpdateDownload(busy = true)
        val manager = getSystemService(NotificationManager::class.java)
        manager?.cancel(READY_ID)
        scope.launch {
            var last = -1
            // A dropped connection (the phone changed network, or the system cut the socket) starts the download again.
            var result: Result<Unit> = Result.failure(IllegalStateException("The update failed."))
            for (attempt in 1..3) {
                result = download(info) { p ->
                    if (p != last) {
                        last = p
                        launch {
                            if (running && UpdateSignal.installResult.terminalMessage == null) {
                                UpdateSignal.download.value = UpdateDownload(busy = true, percent = p)
                                runCatching { manager?.notify(NOTIFICATION_ID, notification(p)) }
                            }
                        }
                    }
                }
                val e = result.exceptionOrNull()
                if (e == null || e is IllegalStateException) break // done, or the file itself is wrong: no point retrying
                if (attempt < 3) kotlinx.coroutines.delay(2_000L * attempt)
            }
            result
                .onSuccess {
                    UpdateSignal.download.value = UpdateDownload(message = UpdateSignal.installResult.terminalMessage
                        ?: "Downloaded. Confirm the install when Android asks.")
                }
                .onFailure {
                    UpdateSignal.installResult.sessionFailed()
                    // A file that does not match its checksum is not a connection problem: say what really happened.
                    val wrongFile = it is IllegalStateException && it.message?.contains("checksum") == true
                    UpdateSignal.download.value = UpdateDownload(
                        message = it.message?.takeIf { wrongFile } ?: "The download was interrupted. Check your connection and tap Install again.",
                    )
                }
            running = false
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
        return START_NOT_STICKY
    }

    internal open suspend fun download(info: UpdateInfo, progress: (Int) -> Unit): Result<Unit> =
        AppUpdater.install(applicationContext, info, progress)

    /** Android 15 stops a "data sync" service after six hours a day and expects it to stop itself when told. */
    override fun onTimeout(startId: Int, fgsType: Int) {
        running = false
        scope.coroutineContext[kotlinx.coroutines.Job]?.cancel()
        UpdateSignal.download.value = UpdateDownload(message = "The download took too long. Tap Install to try again.")
        stopSelf()
    }

    override fun onDestroy() {
        scope.coroutineContext[kotlinx.coroutines.Job]?.cancel()
        if (running) {
            running = false
            UpdateSignal.download.value = UpdateDownload(message = "Download stopped. Tap Install to try again.")
        }
        super.onDestroy()
    }

    private fun notification(percent: Int): Notification {
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_notification)
            .setLargeIcon(com.duochat.app.notifications.DuoNotifications.brandIcon(this))
            .setContentTitle("Downloading the PrivCord update")
            .setContentText(if (percent < 0) "Downloading…" else "$percent%")
            .setProgress(100, percent.coerceIn(0, 100), percent < 0)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setContentIntent(open)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .build()
    }

    companion object {
        const val CHANNEL_ID = "privcord_updates"
        const val NOTIFICATION_ID = 9002
        const val READY_ID = 9003

        fun createChannel(context: Context) {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
            context.getSystemService(NotificationManager::class.java)?.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "App updates", NotificationManager.IMPORTANCE_LOW),
            )
        }

        fun start(context: Context, info: UpdateInfo) {
            val intent = Intent(context, UpdateService::class.java)
                .putExtra("code", info.versionCode).putExtra("name", info.versionName)
                .putExtra("url", info.url).putExtra("sha", info.sha256)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) context.startForegroundService(intent) else context.startService(intent)
        }
    }
}
