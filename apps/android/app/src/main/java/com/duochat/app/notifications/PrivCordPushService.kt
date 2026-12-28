package com.duochat.app.notifications

import android.content.Context
import com.duochat.app.data.SettingsRepository
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.PushService
import org.unifiedpush.android.connector.UnifiedPush
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage
import java.security.MessageDigest
import java.security.SecureRandom

/** An optional wake hint. Notification content is fetched and verified by the regular encrypted engine. */
class PrivCordPushService : PushService() {
    override fun onNewEndpoint(endpoint: PushEndpoint, instance: String) {
        if (instance != INSTANCE || endpoint.temporary) return
        val url = runCatching { java.net.URI(endpoint.url) }.getOrNull() ?: return
        if (url.scheme != "https" || url.host == null || url.userInfo != null ||
            url.fragment != null || endpoint.url.length > 2048) return
        SettingsRepository(this).update {
            if (pushWakeEnabled) copy(pushEndpoint = endpoint.url) else this
        }
    }

    override fun onMessage(message: PushMessage, instance: String) {
        if (instance != INSTANCE || message.content.size != SECRET_LENGTH) return
        val settings = SettingsRepository(this).settings.value
        if (settings.pushWakeEnabled && settings.pushEndpoint.isNotEmpty() &&
            MessageDigest.isEqual(settings.pushSecret.toByteArray(Charsets.US_ASCII), message.content)) {
            BackgroundCheck.wake(this)
        }
    }

    override fun onRegistrationFailed(reason: FailedReason, instance: String) = forgetEndpoint(instance)
    override fun onUnregistered(instance: String) = forgetEndpoint(instance)

    private fun forgetEndpoint(instance: String) {
        if (instance == INSTANCE) SettingsRepository(this).update { copy(pushEndpoint = "") }
    }

    companion object {
        private const val INSTANCE = "privcord-wake-v1"
        private const val SECRET_LENGTH = 32

        fun newSecret(): String = ByteArray(SECRET_LENGTH / 2).also { SecureRandom().nextBytes(it) }
            .joinToString("") { "%02x".format(it.toInt() and 0xff) }

        fun distributors(context: Context): List<String> = UnifiedPush.getDistributors(context)

        fun register(context: Context, distributor: String) {
            check(SettingsRepository(context).settings.value.pushWakeEnabled) {
                "Push wake is paused by the current connection settings."
            }
            UnifiedPush.saveDistributor(context, distributor)
            UnifiedPush.register(context, INSTANCE, messageForDistributor = "PrivCord")
        }

        fun unregister(context: Context) = UnifiedPush.unregister(context, INSTANCE)
    }
}
