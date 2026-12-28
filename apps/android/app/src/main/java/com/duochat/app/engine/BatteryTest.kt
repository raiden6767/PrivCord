package com.duochat.app.engine

import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.TrafficStats
import android.os.BatteryManager
import android.os.Process
import android.os.SystemClock
import android.provider.Settings
import com.duochat.app.data.AppSettings
import org.json.JSONObject

/** Samples already maintained by Android. No timer, permission, or service is needed to run a test. */
internal class BatteryTest(private val context: Context) {
    private val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    data class Sample(
        val elapsedMs: Long, val boot: Int, val percent: Int, val chargeUah: Long,
        val bytes: Long, val mode: String, val onPower: Boolean,
    ) {
        fun json(): JSONObject = JSONObject().put("time", elapsedMs).put("boot", boot)
            .put("percent", percent).put("charge", chargeUah).put("bytes", bytes)
            .put("mode", mode).put("power", onPower)
    }

    data class Result(val start: Sample, val end: Sample, val interrupted: Boolean) {
        val durationMs get() = end.elapsedMs - start.elapsedMs
        val comparable get() = !interrupted && start.boot == end.boot && durationMs > 0 &&
            start.mode == end.mode && start.percent >= end.percent
        val pointsUsed get() = if (comparable) start.percent - end.percent else null
        val chargeUsedMah get() = if (comparable && end.chargeUah > 0 && start.chargeUah >= end.chargeUah) {
            (start.chargeUah - end.chargeUah) / 1_000.0
        } else null
        val appNetworkBytes get() = if (start.boot == end.boot && start.bytes >= 0 && end.bytes >= start.bytes) {
            end.bytes - start.bytes
        } else null
    }

    fun running(): Sample? = decode(prefs.getString("start", null))

    fun start(settings: AppSettings): Boolean {
        val sample = sample(settings) ?: return false
        if (sample.onPower) return false
        return prefs.edit().putString("start", sample.json().toString()).remove("interrupted").commit()
    }

    fun finish(settings: AppSettings): Result? {
        val start = running() ?: return null
        val end = sample(settings) ?: return null
        val result = Result(start, end, prefs.getBoolean("interrupted", false) || start.onPower || end.onPower)
        val item = JSONObject().put("start", start.json()).put("end", end.json()).put("interrupted", result.interrupted)
        if (!prefs.edit().putString("previous", prefs.getString("latest", null))
                .putString("latest", item.toString()).remove("start").remove("interrupted").commit()) return null
        return result
    }

    fun results(): List<Result> = listOf("latest", "previous").mapNotNull { key ->
        prefs.getString(key, null)?.let { raw ->
            runCatching {
                val json = JSONObject(raw)
                val start = decode(json.getJSONObject("start").toString()) ?: return@runCatching null
                val end = decode(json.getJSONObject("end").toString()) ?: return@runCatching null
                Result(start, end, json.getBoolean("interrupted"))
            }.getOrNull()
        }
    }

    fun clear() { prefs.edit().clear().apply() }

    private fun sample(settings: AppSettings): Sample? {
        val battery = context.getSystemService(BatteryManager::class.java) ?: return null
        val sticky = context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val max = sticky?.getIntExtra(BatteryManager.EXTRA_SCALE, 0) ?: 0
        val level = sticky?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
        val percent = if (max > 0 && level in 0..max) level * 100 / max
            else battery.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)
        if (percent !in 0..100) return null
        val boot = Settings.Global.getInt(context.contentResolver, Settings.Global.BOOT_COUNT, -1)
        if (boot < 0) return null
        val rx = TrafficStats.getUidRxBytes(Process.myUid())
        val tx = TrafficStats.getUidTxBytes(Process.myUid())
        return Sample(
            SystemClock.elapsedRealtime(), boot, percent,
            battery.getLongProperty(BatteryManager.BATTERY_PROPERTY_CHARGE_COUNTER),
            if (rx >= 0 && tx >= 0) rx + tx else -1,
            mode(settings),
            battery.isCharging || (sticky?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0) != 0,
        )
    }

    companion object {
        const val PREFS = "privcord.battery-test.v1"

        fun mode(settings: AppSettings): String = when {
            settings.keepRunning -> "Always connected"
            settings.pushWakeEnabled -> "Push wake"
            settings.periodicDelivery -> "Periodic checks"
            settings.pushDelivery -> "Push wake paused"
            else -> "While app is open"
        }

        fun connectedToPower(context: Context) = interrupt(context)

        fun deliveryChanged(context: Context, before: AppSettings, after: AppSettings) {
            if (mode(before) != mode(after) || before.mesh != after.mesh || before.network != after.network) interrupt(context)
        }

        private fun interrupt(context: Context) {
            val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            if (prefs.contains("start")) prefs.edit().putBoolean("interrupted", true).apply()
        }

        private fun decode(raw: String?): Sample? = raw?.let {
            runCatching {
                val row = JSONObject(it)
                Sample(row.getLong("time"), row.getInt("boot"), row.getInt("percent"), row.getLong("charge"),
                    row.getLong("bytes"), row.getString("mode"), row.getBoolean("power"))
            }.getOrNull()
        }
    }
}
