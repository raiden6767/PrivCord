package com.duochat.app.rustcore;

import java.time.OffsetDateTime;
import java.time.ZoneId;
import org.junit.Test;
import static org.junit.Assert.assertEquals;

public class LocalScheduleTimesTest {
    private static long stamp(String datetime) {
        return OffsetDateTime.parse(datetime).toInstant().toEpochMilli();
    }

    @Test public void keepsTomorrowAtEightAcrossBothClockChanges() {
        ZoneId zone = ZoneId.of("America/New_York");
        assertEquals(stamp("2026-03-08T08:00:00-04:00"),
                LocalScheduleTimes.choices(stamp("2026-03-07T20:00:00-05:00"), zone).get("Tomorrow morning").longValue());
        assertEquals(stamp("2026-11-01T08:00:00-05:00"),
                LocalScheduleTimes.choices(stamp("2026-10-31T20:00:00-04:00"), zone).get("Tomorrow morning").longValue());
    }

    @Test public void inAnHourUsesElapsedTimeWhenTheClockJumps() {
        ZoneId zone = ZoneId.of("America/New_York");
        assertEquals(stamp("2026-03-08T04:00:00-04:00"),
                LocalScheduleTimes.choices(stamp("2026-03-08T01:57:25-05:00"), zone).get("In an hour").longValue());
    }
}
