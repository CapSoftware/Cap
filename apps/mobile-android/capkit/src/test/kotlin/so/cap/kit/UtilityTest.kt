package so.cap.kit

import java.time.DayOfWeek
import java.time.Instant
import java.time.ZoneId
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class FormattingTest {
    @Test
    fun formatsTimestamps() {
        assertEquals("0:00", CapFormat.timestamp(0.0))
        assertEquals("1:05", CapFormat.timestamp(65.9))
        assertEquals("1:02:03", CapFormat.timestamp(3723.0))
        assertEquals("0:00", CapFormat.timestamp(Double.NEGATIVE_INFINITY))
        assertNull(CapFormat.duration(null))
        assertNull(CapFormat.duration(Double.NaN))
    }

    @Test
    fun buildsFlags() {
        assertEquals("🇬🇧", CapFormat.flag("gb"))
        assertNull(CapFormat.flag("USA"))
        assertNull(CapFormat.flag("1A"))
    }

    @Test
    fun formatsPercentages() {
        assertEquals(CapFormat.percentage(0.5), CapFormat.percentage(50.0))
    }

    @Test
    fun durationsRejectWhatCannotBeShown() {
        assertEquals("2:05", CapFormat.duration(125.4))
        assertEquals("0:00", CapFormat.duration(0.0))
        assertNull(CapFormat.duration(-1.0))
        assertNull(CapFormat.duration(Double.POSITIVE_INFINITY))
        assertEquals("0:00", CapFormat.timestamp(Double.NaN))
        assertEquals("0:59", CapFormat.timestamp(59.999))
        assertEquals("59:59", CapFormat.timestamp(3599.0))
        assertEquals("100:00:00", CapFormat.timestamp(360000.0))
    }

    @Test
    fun percentagesRoundLikeIOS() {
        val expected =
            mapOf(
                0.0 to "0%",
                0.5 to "50%",
                58.3 to "58.3%",
                41.6 to "41.6%",
                1.0 to "100%",
                1.5 to "1.5%",
                0.005 to "0.5%",
                0.0005 to "0%",
                0.125 to "12.5%",
                0.0025 to "0.2%",
                100.0 to "100%",
                0.999 to "99.9%",
                0.9995 to "100%",
                33.333 to "33.3%",
                0.0835 to "8.4%",
                0.0845 to "8.4%",
                250.0 to "250%",
                99.95 to "100%",
                99.949 to "99.9%",
                -0.5 to "-50%",
                -50.0 to "-5,000%",
                0.2225 to "22.2%",
                0.2235 to "22.4%",
                2.675 to "2.7%",
                12345.678 to "12,345.7%",
                Double.NaN to "NaN%",
                Double.POSITIVE_INFINITY to "∞%",
                Double.NEGATIVE_INFINITY to "-∞%",
            )
        for ((value, text) in expected) {
            assertEquals(value.toString(), text, CapFormat.percentage(value))
        }
    }

    @Test
    fun countsUseCompactNames() {
        val expected =
            mapOf(
                0 to "0",
                7 to "7",
                999 to "999",
                1000 to "1K",
                1049 to "1K",
                1050 to "1K",
                1051 to "1.1K",
                1200 to "1.2K",
                1250 to "1.2K",
                1350 to "1.4K",
                1450 to "1.4K",
                1550 to "1.6K",
                1950 to "2K",
                1999 to "2K",
                9949 to "9.9K",
                9950 to "10K",
                9999 to "10K",
                10000 to "10K",
                12345 to "12.3K",
                99949 to "99.9K",
                99950 to "100K",
                150000 to "150K",
                999499 to "999.5K",
                999949 to "999.9K",
                999950 to "1M",
                999999 to "1M",
                1000000 to "1M",
                1050000 to "1M",
                1150000 to "1.2M",
                1250000 to "1.2M",
                1500000000 to "1.5B",
                Int.MAX_VALUE to "2.1B",
                -999 to "-999",
                -1200 to "-1.2K",
                -999950 to "-1M",
                Int.MIN_VALUE to "-2.1B",
            )
        for ((value, text) in expected) {
            assertEquals(value.toString(), text, CapFormat.count(value))
        }
    }

    @Test
    fun relativeDatesMatchIOS() {
        val lines = javaClass.getResource("/relative-dates.txt")!!.readText().lines()
        var zone = ZoneId.of("UTC")
        var firstDay = DayOfWeek.MONDAY
        var now = Instant.EPOCH
        var checked = 0
        for (line in lines.filter { it.isNotEmpty() }) {
            if (line.startsWith("zone ")) {
                val fields = line.split(' ')
                zone = ZoneId.of(fields[1])
                firstDay = DayOfWeek.valueOf(fields[2])
                now = Instant.ofEpochSecond(fields[3].toLong())
                continue
            }
            val (offset, expected) = line.split('|')
            val date = now.minusSeconds(offset.toLong())
            assertEquals("$zone $offset", expected, CapFormat.relative(date, now, zone, firstDay))
            checked += 1
        }
        assertEquals(192, checked)
    }

    @Test
    fun relativeDatesWithinAMinuteAreJustNow() {
        val now = Instant.parse("2026-11-30T12:00:00Z")
        val utc = ZoneId.of("UTC")
        for (seconds in listOf(0L, 1, 59, -1, -59)) {
            val text = CapFormat.relative(now.minusSeconds(seconds), now, utc, DayOfWeek.MONDAY)
            assertEquals(seconds.toString(), "Just now", text)
        }
        assertEquals(
            "Just now",
            CapFormat.relative(now.minusMillis(59_999), now, utc, DayOfWeek.MONDAY),
        )
        assertEquals(
            "1 min. ago",
            CapFormat.relative(now.minusSeconds(60), now, utc, DayOfWeek.MONDAY),
        )
        assertEquals(
            "in 1 min.",
            CapFormat.relative(now.plusSeconds(60), now, utc, DayOfWeek.MONDAY),
        )
        assertEquals(
            "1 min. ago",
            CapFormat.relative(now.minusMillis(89_400), now, utc, DayOfWeek.MONDAY),
        )
        assertEquals(
            "2 min. ago",
            CapFormat.relative(now.minusMillis(89_500), now, utc, DayOfWeek.MONDAY),
        )
    }

    @Test
    fun byteCountsMatchIOS() {
        val expected =
            mapOf(
                0L to "Zero KB",
                1L to "1 byte",
                2L to "2 bytes",
                999L to "999 bytes",
                1000L to "1 KB",
                1024L to "1 KB",
                1499L to "1 KB",
                1500L to "2 KB",
                2500L to "3 KB",
                999_499L to "999 KB",
                999_500L to "1 MB",
                1_049_999L to "1 MB",
                1_050_000L to "1.1 MB",
                1_250_000L to "1.3 MB",
                25_000_000L to "25 MB",
                999_949_999L to "999.9 MB",
                999_950_000L to "1 GB",
                1_005_000_000L to "1.01 GB",
                1_025_000_000L to "1.03 GB",
                5_000_000_000L to "5 GB",
                999_999_999_999L to "1 TB",
                1_234_567_890_123L to "1.23 TB",
                1_000_000_000_000_000L to "1 PB",
                Long.MAX_VALUE to "9.22 EB",
                -1L to "-1 byte",
                -1500L to "-2 KB",
                -1_500_000L to "-1.5 MB",
            )
        for ((value, text) in expected) {
            assertEquals(value.toString(), text, CapFormat.byteCount(value))
        }
    }

    @Test
    fun namesRegionsAndKeepsUnknownCodes() {
        assertEquals("United Kingdom", CapFormat.regionName("gb", Locale.ENGLISH))
        assertEquals("Deutschland", CapFormat.regionName("DE", Locale.GERMAN))
        assertEquals("xx", CapFormat.regionName("xx", Locale.ENGLISH))
        assertEquals("", CapFormat.regionName("", Locale.ENGLISH))
        assertEquals("not a code", CapFormat.regionName("not a code", Locale.ENGLISH))
    }
}
