package com.duochat.app.data

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationManager
import android.os.Build
import android.os.CancellationSignal
import android.os.SystemClock
import androidx.core.content.ContextCompat
import kotlin.coroutines.resume
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull

internal const val GEOHASH_ALPHABET = "0123456789bcdefghjkmnpqrstuvwxyz"
private const val MAX_LOCATION_AGE_NS = 5 * 60 * 1_000_000_000L

internal fun locationChannelName(raw: String): String? =
    raw.trim().removePrefix("#").lowercase().takeIf { code ->
        code.length in 2..5 && code.all { it in GEOHASH_ALPHABET }
    }?.let { "area-$it" }

internal fun locationAreaCodes(latitude: Double, longitude: Double): List<String> {
    if (latitude !in -90.0..90.0 || longitude !in -180.0..180.0) return emptyList()
    var south = -90.0
    var north = 90.0
    var west = -180.0
    var east = 180.0
    var bits = 0
    val hash = buildString {
        repeat(25) { index ->
            val isEastOrNorth = if (index % 2 == 0) {
                val midpoint = (west + east) / 2
                (longitude >= midpoint).also { if (it) west = midpoint else east = midpoint }
            } else {
                val midpoint = (south + north) / 2
                (latitude >= midpoint).also { if (it) south = midpoint else north = midpoint }
            }
            bits = (bits shl 1) or (if (isEastOrNorth) 1 else 0)
            if (index % 5 == 4) {
                append(GEOHASH_ALPHABET[bits])
                bits = 0
            }
        }
    }
    return listOf(hash, hash.take(4), hash.take(2))
}

/** Obtain a single network-location fix, then keep only its coarse room codes. */
internal suspend fun nearbyLocationAreas(context: Context): List<String> {
    if (ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_COARSE_LOCATION) != PackageManager.PERMISSION_GRANTED) {
        return emptyList()
    }
    val manager = context.getSystemService(LocationManager::class.java) ?: return emptyList()
    fun codes(location: Location?): List<String> {
        if (location == null || SystemClock.elapsedRealtimeNanos() - location.elapsedRealtimeNanos > MAX_LOCATION_AGE_NS) {
            return emptyList()
        }
        return locationAreaCodes(location.latitude, location.longitude)
    }
    val providers = if (Build.VERSION.SDK_INT >= 31) {
        listOf(LocationManager.FUSED_PROVIDER, LocationManager.NETWORK_PROVIDER)
    } else {
        listOf(LocationManager.NETWORK_PROVIDER)
    }
    val enabled = providers.filter { runCatching { manager.isProviderEnabled(it) }.getOrDefault(false) }
    val provider = enabled.firstOrNull() ?: return emptyList()
    if (Build.VERSION.SDK_INT >= 30) {
        val current = withTimeoutOrNull(6_000L) {
            suspendCancellableCoroutine<List<String>> { continuation ->
                val signal = CancellationSignal()
                continuation.invokeOnCancellation { signal.cancel() }
                try {
                    manager.getCurrentLocation(provider, signal, ContextCompat.getMainExecutor(context)) {
                        continuation.resume(codes(it))
                    }
                } catch (_: IllegalArgumentException) {
                    continuation.resume(emptyList())
                } catch (_: SecurityException) {
                    continuation.resume(emptyList())
                }
            }
        }.orEmpty()
        if (current.isNotEmpty()) return current
    }
    return enabled.firstNotNullOfOrNull {
        runCatching { codes(manager.getLastKnownLocation(it)) }.getOrNull()?.takeIf { cached -> cached.isNotEmpty() }
    }.orEmpty()
}
