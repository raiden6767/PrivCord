package com.duochat.app.engine

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class BatteryTestTest {
    private val start = BatteryTest.Sample(1_000L, 2, 80, 3_500_000L, 1_500L, "Periodic checks", false)
    private val end = start.copy(elapsedMs = 3_601_000L, percent = 79, chargeUah = 3_460_000L, bytes = 2_500L)

    @Test fun reportsDeviceDrainAndAppTrafficSeparately() {
        val result = BatteryTest.Result(start, end, false)
        assertEquals(3_600_000L, result.durationMs)
        assertEquals(1, result.pointsUsed)
        assertEquals(40.0, result.chargeUsedMah!!, 0.0)
        assertEquals(1_000L, result.appNetworkBytes)
    }

    @Test fun chargingRebootAndModeChangesInvalidateBatteryComparison() {
        assertNull(BatteryTest.Result(start, end, true).pointsUsed)
        assertNull(BatteryTest.Result(start, end.copy(mode = "Always connected"), false).pointsUsed)
        val afterReboot = BatteryTest.Result(start, end.copy(boot = 3), false)
        assertNull(afterReboot.pointsUsed)
        assertNull(afterReboot.appNetworkBytes)
    }

    @Test fun aPhoneWithoutAChargeCounterStillReportsBatteryPercentage() {
        val result = BatteryTest.Result(start, end.copy(chargeUah = Long.MIN_VALUE, bytes = -1), false)
        assertEquals(1, result.pointsUsed)
        assertNull(result.chargeUsedMah)
        assertNull(result.appNetworkBytes)
    }
}
