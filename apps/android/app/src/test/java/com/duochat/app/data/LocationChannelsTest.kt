package com.duochat.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LocationChannelsTest {
    @Test fun areaCodesStayCoarseAndUseTheStandardGeohashAlphabet() {
        assertEquals(listOf("u4pru", "u4pr", "u4p"), locationAreaCodes(57.64911, 10.40744))
        assertEquals(emptyList<String>(), locationAreaCodes(Double.NaN, 10.40744))
        assertEquals("area-u4pru", locationChannelName(" U4PRU "))
        assertNull(locationChannelName("u4pruy"))
        assertNull(locationChannelName("u40a"))
    }
}
