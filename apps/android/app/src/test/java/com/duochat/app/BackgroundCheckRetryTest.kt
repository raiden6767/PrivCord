package com.duochat.app

import com.duochat.app.notifications.retryInterruptedPush
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class BackgroundCheckRetryTest {
    @Test fun onlyEnabledOneShotConnectivityInterruptionsRetry() {
        assertTrue(retryInterruptedPush(true, true, true))
        assertFalse(retryInterruptedPush(false, true, true))
        assertFalse(retryInterruptedPush(true, false, true))
        assertFalse(retryInterruptedPush(true, true, false))
    }
}
