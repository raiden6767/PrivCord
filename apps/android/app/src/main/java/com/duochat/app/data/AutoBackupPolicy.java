package com.duochat.app.data;

import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.Map;
import java.util.regex.Pattern;

/** Time and file-selection rules for Android's backup scheduler. */
final class AutoBackupPolicy {
    private static final long WEEK_MS = 7L * 24 * 60 * 60 * 1000;
    private static final int KEEP = 3;
    private static final Pattern AUTO_NAME =
            Pattern.compile("PrivCord-backup-[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9]{4}(?: \\([0-9]+\\))?\\.txt");

    private AutoBackupPolicy() {}

    static boolean isDue(long now, long lastAt) {
        return lastAt <= 0 || now < lastAt || now - lastAt >= WEEK_MS;
    }

    static List<String> toPrune(Map<String, String> idToName, String newBackupId) {
        // If the provider is still catching up, do not prune based on an incomplete listing.
        String newestName = idToName.get(newBackupId);
        if (newestName == null || !AUTO_NAME.matcher(newestName).matches()) return new ArrayList<>();
        List<Map.Entry<String, String>> others = new ArrayList<>();
        for (Map.Entry<String, String> item : idToName.entrySet()) {
            if (!item.getKey().equals(newBackupId) && AUTO_NAME.matcher(item.getValue()).matches()) others.add(item);
        }
        others.sort(Map.Entry.<String, String>comparingByValue(Comparator.reverseOrder()));
        List<String> expired = new ArrayList<>();
        for (int i = KEEP - 1; i < others.size(); i++) expired.add(others.get(i).getKey());
        return expired;
    }
}
