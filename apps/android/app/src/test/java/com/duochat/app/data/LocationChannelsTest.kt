package com.duochat.app.data

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LocationChannelsTest {
    @Test fun areaCodesStayCoarseAndUseTheStandardGeohashAlphabet() {
        assertEquals(listOf("u4pru", "u4pr", "u4"), locationAreaCodes(57.64911, 10.40744))
        assertEquals(emptyList<String>(), locationAreaCodes(Double.NaN, 10.40744))
        assertEquals("area-u4pru", locationChannelName(" U4PRU "))
        assertEquals("area-u4", locationChannelName(" #U4 "))
        assertEquals("area-u4p", locationChannelName("u4p"))
        assertNull(locationChannelName("u"))
        assertNull(locationChannelName("u4pruy"))
        assertNull(locationChannelName("u40a"))
    }

    @Test fun nearbyPlaceLabelsCanBeResolvedFromTheBundledIndex() {
        val assets = File("src/main/assets/location")
        val code = locationAreaCodes(9.945, 76.347).first()
        val labels = areaLabels(code) { File(assets, it).inputStream() }
        assertEquals(AreaLabels("Kochi", "Kerala", "India"), labels)
    }
}
