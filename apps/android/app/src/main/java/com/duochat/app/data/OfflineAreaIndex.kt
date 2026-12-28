package com.duochat.app.data

import android.content.Context
import java.io.DataInputStream
import java.io.InputStream
import java.io.IOException
import java.util.zip.GZIPInputStream
import kotlin.math.cos
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

internal const val MAX_SAVED_LOCATION_AREAS = 24
private const val REGION_GRID_SIZE = 1024

internal data class AreaLabels(val city: String?, val province: String?, val region: String?)

private data class AreaCell(val x: Int, val y: Int, val longitudeBits: Int, val latitudeBits: Int) {
    val longitude: Double get() = (x + 0.5) * 360 / (1 shl longitudeBits) - 180
    val latitude: Double get() = (y + 0.5) * 180 / (1 shl latitudeBits) - 90
}

private fun decodeCell(code: String): AreaCell {
    var x = 0
    var y = 0
    var longitudeBits = 0
    var latitudeBits = 0
    code.forEach { character ->
        val value = GEOHASH_ALPHABET.indexOf(character)
        for (offset in 4 downTo 0) {
            val bit = (value shr offset) and 1
            if (longitudeBits == latitudeBits) {
                x = (x shl 1) or bit
                longitudeBits++
            } else {
                y = (y shl 1) or bit
                latitudeBits++
            }
        }
    }
    return AreaCell(x, y, longitudeBits, latitudeBits)
}

internal fun areaLabels(code: String, openAsset: (String) -> InputStream): AreaLabels {
    require(code.length == 5 && locationChannelName(code) == "area-$code")
    fun open(file: String) = GZIPInputStream(openAsset(file).buffered())
    val local = decodeCell(code)
    // Index the province from the centre of the city cell, including cells near a border.
    val regionId = DataInputStream(open("regions.u16.pack")).use { index ->
        val x = local.x shr (local.longitudeBits - 10)
        val y = local.y shr (local.latitudeBits - 10)
        val offset = 2 * (y * REGION_GRID_SIZE + x)
        if (index.skipBytes(offset) != offset) throw IOException("Incomplete region index")
        index.readUnsignedShort()
    }
    val region = open("regions.tsv.pack").bufferedReader().useLines { lines ->
        lines.drop(regionId).firstOrNull()?.split('\t', limit = 2).orEmpty()
    }
    val latitude = local.latitude
    val longitude = local.longitude
    val longitudeScale = cos(Math.toRadians(latitude))
    var nearestCity: String? = null
    var nearestDistance = 0.27 * 0.27 // About 30 km from the centre of the city cell.
    open("cities.tsv.pack").bufferedReader().useLines { lines ->
        lines.forEach { line ->
            val fields = line.split('\t', limit = 3)
            val north = fields[0].toDouble() - latitude
            val east = ((fields[1].toDouble() - longitude + 540) % 360 - 180) * longitudeScale
            val distance = north * north + east * east
            if (distance < nearestDistance) {
                nearestDistance = distance
                nearestCity = fields[2]
            }
        }
    }
    return AreaLabels(nearestCity, region.getOrNull(0)?.ifBlank { null }, region.getOrNull(1)?.ifBlank { null })
}

internal suspend fun offlineAreaLabels(context: Context, cityCode: String): AreaLabels? =
    withContext(Dispatchers.IO) {
        try {
            areaLabels(cityCode) { context.assets.open("location/$it") }
        } catch (_: IOException) {
            null
        }
    }
