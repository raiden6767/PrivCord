package com.duochat.app

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build
import com.duochat.app.data.AppUpdate
import com.duochat.app.data.NetworkConfig
import com.duochat.app.data.SettingsRepository
import com.duochat.app.data.UpdateInfo
import androidx.compose.runtime.mutableStateOf
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

/** The state of a running or finished update download, shared by [UpdateService] and the buttons that start it. */
data class UpdateDownload(val busy: Boolean = false, val percent: Int = -1, val message: String? = null)

object UpdateSignal {
    val download = mutableStateOf(UpdateDownload())
    val resumes = mutableStateOf(0)
    // Service, receiver and installer session registration update this on the main thread.
    internal val installResult = InstallResultState()
    private const val CHECK_PREFS = "privcord.update.check"
    fun lastCheck(context: Context): Long = context.getSharedPreferences(CHECK_PREFS, Context.MODE_PRIVATE).getLong("lastCheck", 0L)
    fun recordCheck(context: Context, at: Long) {
        context.getSharedPreferences(CHECK_PREFS, Context.MODE_PRIVATE).edit().putLong("lastCheck", at).apply()
    }
}

/**
 * In-app updates without a store: read the small `android.json` from our release, and if there is a newer build, stream
 * its APK straight into Android's installer (nothing is written to a file of ours). The user confirms the install and
 * Android refuses it unless it is signed with the same key as the installed app, so a swapped file cannot install.
 * The checksum only catches a damaged download.
 */
object AppUpdater {
    /** Failure if the server could not be reached or the file is not ours; success(null) when already up to date. */
    suspend fun latest(context: Context): Result<UpdateInfo?> = withContext(Dispatchers.IO) {
        runCatching {
            val testBuild = BuildConfig.PRIVCORD_TEST_UPDATES
            val abi = AppUpdate.compatibleAbi(Build.SUPPORTED_ABIS.toList(), testBuild) ?: return@runCatching null
            val manifestUrl = if (testBuild) AppUpdate.TEST_INFO_URL else AppUpdate.INFO_URL
            val settings = SettingsRepository(context).settings
            requireUpdateAllowed(settings.value.network)
            // Not from a cache: GitHub's download address can be served stale for minutes, and "is there a newer build" must
            // be answered with the latest file (the changing query makes a shared cache fetch it again).
            val body = withConnection(manifestUrl + "?t=" + System.currentTimeMillis() / 60_000) { conn ->
                conn.inputStream.use { it.readBytes().decodeToString() }
            }
            requireUpdateAllowed(settings.value.network)
            val info = AppUpdate.parse(body, abi.takeIf { testBuild }) ?: error("The update information is not valid.")
            info.takeIf { AppUpdate.isNewer(it, BuildConfig.VERSION_CODE) }
        }
    }

    /** Downloads the APK into an install session and hands it to Android, which asks the user to confirm. */
    suspend fun install(context: Context, info: UpdateInfo, progress: (Int) -> Unit): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val testBuild = BuildConfig.PRIVCORD_TEST_UPDATES
            val abi = AppUpdate.compatibleAbi(Build.SUPPORTED_ABIS.toList(), testBuild)
                ?: error("There is no update for this device.")
            check(AppUpdate.isEligible(info, abi.takeIf { testBuild }) && AppUpdate.isNewer(info, BuildConfig.VERSION_CODE)) {
                "The update does not belong to this app version or device."
            }
            val settings = SettingsRepository(context).settings
            requireUpdateAllowed(settings.value.network)
            val installer = context.packageManager.packageInstaller
            withConnection(info.url) { conn ->
                val length = conn.contentLengthLong
                progress(if (length > 0) 0 else -1)
                val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
                if (length > 0) params.setSize(length)
                val id = installer.createSession(params)
                try {
                    installer.openSession(id).use { session ->
                        val digest = MessageDigest.getInstance("SHA-256")
                        conn.inputStream.use { input ->
                            session.openWrite("update.apk", 0, length).use { out ->
                                val buffer = ByteArray(64 * 1024)
                                var done = 0L
                                while (true) {
                                    requireUpdateAllowed(settings.value.network)
                                    val n = input.read(buffer)
                                    if (n < 0) break
                                    coroutineContext.ensureActive()
                                    out.write(buffer, 0, n)
                                    digest.update(buffer, 0, n)
                                    done += n
                                    if (length > 0) progress((done * 100 / length).toInt())
                                }
                                session.fsync(out)
                            }
                        }
                        val got = digest.digest().joinToString("") { "%02x".format(it) }
                        check(got == info.sha256) { "The download did not match its checksum. Try again." }
                        val result = Intent(context, InstallResultReceiver::class.java).setPackage(context.packageName)
                        @SuppressLint("InlinedApi")
                        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
                        requireUpdateAllowed(settings.value.network)
                        coroutineContext.ensureActive()
                        withContext(Dispatchers.Main.immediate) { UpdateSignal.installResult.beginSession(id) }
                        session.commit(PendingIntent.getBroadcast(context, id, result, flags).intentSender)
                    }
                } catch (e: Throwable) {
                    runCatching { installer.abandonSession(id) }
                    throw e
                }
            }
        }
    }

    fun cancelPending(context: Context): Result<Unit> = runCatching {
        val id = UpdateSignal.installResult.pendingSessionId() ?: return@runCatching
        context.packageManager.packageInstaller.abandonSession(id)
        UpdateSignal.installResult.finish(id, "Installation cancelled. Tap Install to try again.")
        context.getSystemService(android.app.NotificationManager::class.java)?.cancel(UpdateService.READY_ID)
        UpdateSignal.download.value = UpdateDownload(message = UpdateSignal.installResult.terminalMessage)
    }

    private fun requireUpdateAllowed(network: NetworkConfig) {
        check(AppUpdate.mayCheck(network)) { "Updates are paused by your connection settings." }
    }

    private inline fun <T> withConnection(url: String, use: (HttpURLConnection) -> T): T {
        val connection = (URL(url).openConnection() as HttpURLConnection).apply {
            connectTimeout = 15_000
            readTimeout = 30_000
            instanceFollowRedirects = true
            useCaches = false
            setRequestProperty("Cache-Control", "no-cache")
            setRequestProperty("User-Agent", "PrivCord")
        }
        return try {
            use(connection)
        } finally {
            connection.disconnect()
        }
    }
}

/** Tracks the current install session so delayed callbacks cannot replace a newer attempt. */
internal class InstallResultState {
    private var sessionId: Int? = null // null also allows a result after process recreation
    var terminalMessage: String? = null
        private set
    val awaitingConfirmation: Boolean get() = (sessionId ?: -1) >= 0 && terminalMessage == null
    var confirmationIntent: Intent? = null
        private set

    fun beginDownload() { sessionId = -1; terminalMessage = null; confirmationIntent = null }
    fun beginSession(id: Int) { sessionId = id; terminalMessage = null; confirmationIntent = null }
    fun sessionFailed() { beginDownload() }
    fun rememberConfirmation(id: Int, intent: Intent) {
        if (!accepts(id)) return
        sessionId = id
        confirmationIntent = intent
    }
    fun pendingSessionId(): Int? = sessionId?.takeIf { awaitingConfirmation }
    fun accepts(id: Int): Boolean = id >= 0 && (sessionId == null || sessionId == id) && terminalMessage == null
    fun finish(id: Int, message: String): Boolean {
        if (!accepts(id)) return false
        sessionId = id
        terminalMessage = message
        confirmationIntent = null
        return true
    }
}

internal fun installerTerminalMessage(status: Int): String = when (status) {
    PackageInstaller.STATUS_SUCCESS -> "Update installed."
    PackageInstaller.STATUS_FAILURE_ABORTED -> "Installation cancelled. Tap Install to try again."
    PackageInstaller.STATUS_FAILURE_STORAGE -> "Android could not install the update because storage is unavailable. Free up space and try again."
    PackageInstaller.STATUS_FAILURE_BLOCKED -> "Android blocked the installation. Check device settings and try again."
    PackageInstaller.STATUS_FAILURE_CONFLICT, PackageInstaller.STATUS_FAILURE_INCOMPATIBLE,
    PackageInstaller.STATUS_FAILURE_INVALID -> "Android rejected the update. Check the installed version and download again."
    else -> "Android could not install the update. Tap Install to try again."
}

/** Android reports progress and terminal results, including requests for the user to confirm. */
class InstallResultReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (!intent.hasExtra(PackageInstaller.EXTRA_STATUS)) return
        val id = intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1)
        if (!UpdateSignal.installResult.accepts(id)) return
        val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)
        if (status != PackageInstaller.STATUS_PENDING_USER_ACTION) {
            val message = installerTerminalMessage(status)
            if (UpdateSignal.installResult.finish(id, message)) {
                context.getSystemService(android.app.NotificationManager::class.java)?.cancel(UpdateService.READY_ID)
                UpdateSignal.download.value = UpdateDownload(message = message)
            }
            return
        }
        val confirm = if (Build.VERSION.SDK_INT >= 33) {
            intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)
        } ?: run {
            val message = "Android did not provide an install confirmation. Tap Install to try again."
            if (UpdateSignal.installResult.finish(id, message)) {
                context.getSystemService(android.app.NotificationManager::class.java)?.cancel(UpdateService.READY_ID)
                UpdateSignal.download.value = UpdateDownload(message = message)
            }
            return
        }
        UpdateSignal.installResult.rememberConfirmation(id, confirm)
        UpdateSignal.download.value = UpdateDownload(message = "Downloaded. Confirm the install when Android asks.")
        // From the background Android blocks opening a screen, so there is always a tap-to-install notification as well.
        runCatching { context.startActivity(Intent(confirm).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
        runCatching {
            UpdateService.createChannel(context)
            val tap = PendingIntent.getActivity(
                context, 1, Intent(confirm).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            val ready = androidx.core.app.NotificationCompat.Builder(context, UpdateService.CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_notification)
                .setLargeIcon(com.duochat.app.notifications.DuoNotifications.brandIcon(context))
                .setContentTitle("PrivCord update is ready")
                .setContentText("Tap to install it")
                .setContentIntent(tap)
                .setAutoCancel(true)
                .setPriority(androidx.core.app.NotificationCompat.PRIORITY_HIGH)
                .build()
            context.getSystemService(android.app.NotificationManager::class.java)?.notify(UpdateService.READY_ID, ready)
        }
    }
}
