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
    @Test public void numericalProviderSuffixesAreSortedAsNumbers() {
        Map<String, String> files = Map.of(
                "written", "PrivCord-backup-2026-12-23-1300 (11).txt",
                "bare", "PrivCord-backup-2026-12-23-1300.txt",
                "nine", "PrivCord-backup-2026-12-23-1300 (9).txt",
                "ten", "PrivCord-backup-2026-12-23-1300 (10).txt",
                "two", "PrivCord-backup-2026-12-23-1300 (2).txt");
        assertEquals(List.of("two", "bare"), AutoBackupPolicy.toPrune(files, "written"));
    }
}
