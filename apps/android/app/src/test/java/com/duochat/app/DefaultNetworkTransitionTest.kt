package com.duochat.app

import com.duochat.app.engine.DefaultNetworkTransition
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DefaultNetworkTransitionTest {
    @Test
    fun handoffIgnoresTheOldWifiAndRetriesWhenMobileDataIsValidated() {
        val route = DefaultNetworkTransition<String>()
        assertFalse(route.available("wifi"))
        assertEquals(false, route.capabilities("wifi", true, true, true)?.restored)
        assertTrue(route.available("mobile"))
        assertFalse(route.lost("wifi"))
        assertNull(route.capabilities("wifi", false, true, false))
        assertEquals(false, route.capabilities("mobile", false, false, false)?.restored)
        assertEquals(true, route.capabilities("mobile", true, false, false)?.restored)
        assertNull(route.capabilities("mobile", true, false, false))
        assertTrue(route.lost("mobile"))
        assertTrue(route.available("wifi"))
    }

    @Test
    fun capabilityChangesOnValidatedRouteUpdateTransferAndMeteringPolicies() {
        val route = DefaultNetworkTransition<String>()
        route.available("default")
        assertEquals(DefaultNetworkTransition.Change(false, true, true), route.capabilities("default", true, true, true))
        assertNull(route.capabilities("stale", true, false, false))
        assertEquals(DefaultNetworkTransition.Change(false, false, true), route.capabilities("default", true, true, false))
        assertEquals(DefaultNetworkTransition.Change(false, true, false), route.capabilities("default", true, false, false))
        assertNull(route.capabilities("default", true, false, false))
    }
}
