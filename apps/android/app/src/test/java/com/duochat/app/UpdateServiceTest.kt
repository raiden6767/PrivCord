package com.duochat.app

import android.app.Application
import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.duochat.app.data.UpdateInfo
import kotlinx.coroutines.awaitCancellation
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Android kills the app if a service started with startForegroundService() does not call startForeground() in time
 * (ForegroundServiceDidNotStartInTimeException). That crashed Install on a phone, so every way the service can be
 * started is checked here, on the JVM.
 */
@RunWith(AndroidJUnit4::class)
@Config(sdk = [35], application = Application::class)
class UpdateServiceTest {
    class PendingUpdateService : UpdateService() {
        override suspend fun download(info: UpdateInfo, progress: (Int) -> Unit): Result<Unit> =
            awaitCancellation()
    }

    private fun intent(url: String) = Intent(ApplicationProvider.getApplicationContext<Application>(), PendingUpdateService::class.java)
        .putExtra("code", 99).putExtra("name", "9.9.9").putExtra("url", url).putExtra("sha", "0".repeat(64))

    private fun start(i: Intent) =
        Robolectric.buildService(PendingUpdateService::class.java, i).create().startCommand(0, 1).get()

    @Test fun itGoesForegroundEvenWhenTheScreenAlreadyMarkedTheDownloadBusy() {
        // What the Install button does just before it starts the service: this is the exact case that crashed.
        UpdateSignal.download.value = UpdateDownload(busy = true)
        val service = start(intent("https://github.com/raiden6767/PrivCord2/releases/download/Android/PrivCord.apk"))
        assertNotNull("startForeground() was not called", shadowOf(service).lastForegroundNotification)
        service.onDestroy()
    }

    @Test fun itGoesForegroundEvenWithNothingToDownload() {
        UpdateSignal.download.value = UpdateDownload(busy = true)
        val service = start(intent(""))
        assertNotNull("startForeground() was not called", shadowOf(service).lastForegroundNotification)
        assertFalse("the screen was left showing a download that never started", UpdateSignal.download.value.busy)
    }

    @Test fun interruptedDownloadCanRestart() {
        val request = intent("https://github.com/raiden6767/PrivCord2/releases/download/Android/PrivCord.apk")
        val first = start(request)
        first.onDestroy()
        assertFalse(UpdateSignal.download.value.busy)
        val retry = start(request)
        assertTrue(UpdateSignal.download.value.busy)
        retry.onTimeout(1, android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        assertFalse(UpdateSignal.download.value.busy)
        retry.onDestroy()
    }

    @Test fun aSecondStartWhileDownloadingDoesNotStopTheService() {
        val request = intent("https://github.com/raiden6767/PrivCord2/releases/download/Android/PrivCord.apk")
        val second = start(request)
        second.onStartCommand(request, 0, 2)
        assertNotNull(shadowOf(second).lastForegroundNotification)
        assertFalse("a second tap stopped the service under the running download", shadowOf(second).isStoppedBySelf)
        second.onDestroy()
    }
}
