package com.duochat.app.rustcore;

import java.time.Instant;
import java.time.LocalDate;
import java.time.ZoneId;
import java.util.LinkedHashMap;
import java.util.Map;

/** Resolves future calendar times in the device's zone, including clock changes. */
final class LocalScheduleTimes {
    private static final long HOUR = 60 * 60 * 1000L;
    private static final long FIVE_MINUTES = 5 * 60 * 1000L;

    private LocalScheduleTimes() {}

    static Map<String, Long> choices(long now, ZoneId zone) {
        LocalDate today = Instant.ofEpochMilli(now).atZone(zone).toLocalDate();
        long evening = today.atTime(18, 0).atZone(zone).toInstant().toEpochMilli();
        long tomorrow = today.plusDays(1).atTime(8, 0).atZone(zone).toInstant().toEpochMilli();
        Map<String, Long> choices = new LinkedHashMap<>();
        choices.put("In an hour", (Math.floorDiv(now + HOUR, FIVE_MINUTES) + 1) * FIVE_MINUTES);
        if (evening - now >= HOUR / 2) choices.put("This evening", evening);
        choices.put("Tomorrow morning", tomorrow);
        return choices;
    }
}
