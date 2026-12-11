package com.duochat.app

import android.app.Application
import com.duochat.app.notifications.DuoNotifications

class DuoChatApp : Application() {
    override fun onCreate() {
        super.onCreate()
        CrashLog.captureLastExit(this)
        CrashLog.install(this)
        com.duochat.app.engine.EngineHost.app = this
        DuoNotifications.ensureChannel(this)
        // Decrypted previews and recordings from older versions (or left by a crash) do not stay in the cache folder.
        runCatching {
            cacheDir.listFiles()
                ?.filter { f -> listOf("voice-", "preview-", "audio-").any { f.name.startsWith(it) } }
                ?.forEach { it.delete() }
            // Copies of big files made for sending that a crash or a kill left behind (up to 2 GB each). Nothing is
            // being sent yet at start, so every one of them is leftover.
            java.io.File(cacheDir, "outgoing").deleteRecursively()
            // Decrypted copies made for "Save" that were never finished (a crash, or the picker was dismissed).
            java.io.File(cacheDir, "saving").deleteRecursively()
        }
        // A safety net for phones that stop the background service: a short check about every 15 minutes.
        com.duochat.app.notifications.BackgroundCheck.reconcile(this)
        android.util.Log.i("DuoChat", "Rust core: ${RustCore.status}")
    }
}
