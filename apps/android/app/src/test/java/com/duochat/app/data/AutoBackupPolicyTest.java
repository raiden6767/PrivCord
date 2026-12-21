package com.duochat.app.data;

import java.util.List;
import java.util.Map;
import org.junit.Test;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

public class AutoBackupPolicyTest {
    @Test public void backupIsDueIfTheClockWentBackwards() {
        long last = 1_700_000_000_000L;
        assertTrue(AutoBackupPolicy.isDue(last - 1_000, last));
        assertFalse(AutoBackupPolicy.isDue(last + 1_000, last));
        assertTrue(AutoBackupPolicy.isDue(last, 0));
    }

    @Test public void keepsTheJustWrittenBackupAndDoesNotPruneUserFiles() {
        Map<String, String> files = Map.of(
                "written", "PrivCord-backup-2026-01-01-0900.txt",
                "previous1", "PrivCord-backup-2026-12-01-0900.txt",
                "previous2", "PrivCord-backup-2026-12-01-0900 (1).txt",
                "previous3", "PrivCord-backup-2026-11-29-0900.txt",
                "own", "PrivCord-backup-0-personal.txt");
        assertEquals(List.of("previous3"), AutoBackupPolicy.toPrune(files, "written"));
        assertTrue(AutoBackupPolicy.toPrune(files, "provider-has-not-listed-output").isEmpty());
    }
}
