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
        assertEquals(false, route.validated("wifi", true))
        assertTrue(route.available("mobile"))
        assertFalse(route.lost("wifi"))
        assertNull(route.validated("wifi", false))
        assertEquals(false, route.validated("mobile", false))
        assertEquals(true, route.validated("mobile", true))
        assertNull(route.validated("mobile", true))
        assertTrue(route.lost("mobile"))
        assertTrue(route.available("wifi"))
    }
}
