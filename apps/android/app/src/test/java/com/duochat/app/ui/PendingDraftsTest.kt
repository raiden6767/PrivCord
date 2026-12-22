package com.duochat.app.ui

import org.junit.Assert.*
import org.junit.Test

class PendingDraftsTest {
    @Test fun oldSaveDoesNotDropNewerTextAndSavedEmptyDraftIsDistinctFromNoDraft() {
        val pending = PendingDrafts()
        pending.put("one", "chat", "first")
        pending.put("one", "chat", "second")
        pending.saved("one", "chat", "first")
        assertEquals("second", pending.get("one", "chat")?.text)
        pending.put("one", "chat", "")
        assertEquals("", pending.get("one", "chat")?.text)
        pending.saved("one", "chat", "")
        assertNull(pending.get("one", "chat"))
    }

    @Test fun staleCompletionCannotClearIdenticalNewEditOrPostWipeDraft() {
        val pending = PendingDrafts()
        val old = pending.put("one", "chat", "same")
        val newer = pending.put("one", "chat", "same")
        pending.saved("one", "chat", "same", old)
        assertEquals(newer, pending.revision("one", "chat"))
        assertEquals("same", pending.get("one", "chat")?.text)
        pending.saved("one", "chat", "same", newer)
        assertNull(pending.get("one", "chat"))
        assertEquals(newer, pending.revision("one", "chat"))
        pending.clear()
        val afterWipe = pending.put("one", "chat", "same")
        assertNotEquals(newer, afterWipe)
        pending.saved("one", "chat", "same", newer)
        assertEquals("same", pending.get("one", "chat")?.text)
    }

    @Test fun alreadyPersistedTextIsNotAConflictOnRetry() {
        assertTrue(draftWasApplied(false, "mine", "mine"))
        assertTrue(draftWasApplied(true, "mine", "mine"))
        assertFalse(draftWasApplied(false, "other", "mine"))
        assertFalse(draftWasApplied(null, "mine", "mine"))
        assertFalse(draftWasApplied(true, null, "mine"))
    }

    @Test fun accountsAreIsolatedAndWipeClearsMemory() {
        val pending = PendingDrafts()
        pending.put("one", "chat", "one")
        pending.put("two", "chat", "two")
        pending.saved("one", "chat", "one")
        assertEquals("two", pending.get("two", "chat")?.text)
        pending.clear()
        assertNull(pending.get("two", "chat"))
    }

    @Test fun navigationRetainsTheCompareAndSetBaseAndConflict() {
        val pending = PendingDrafts()
        pending.put("account", "chat", "local", "old")
        pending.updateBase("account", "chat", "local", "new remote", true)
        assertEquals(PendingDrafts.Edit("local", "new remote", true), pending.get("account", "chat"))
        pending.updateBase("account", "chat", "obsolete", "wrong", false)
        assertEquals("new remote", pending.get("account", "chat")?.base)
    }
}
