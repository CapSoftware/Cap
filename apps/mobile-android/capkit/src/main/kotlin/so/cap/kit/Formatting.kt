package so.cap.kit

import java.math.BigDecimal
import java.math.RoundingMode
import java.text.DecimalFormat
import java.text.DecimalFormatSymbols
import java.time.DayOfWeek
import java.time.Duration
import java.time.Instant
import java.time.ZoneId
import java.time.ZonedDateTime
import java.time.temporal.ChronoUnit
import java.time.temporal.TemporalAdjusters
import java.time.temporal.WeekFields
import java.util.IllformedLocaleException
import java.util.Locale
import kotlin.math.abs
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.roundToLong
import kotlin.math.sign

object CapFormat {
    fun duration(seconds: Double?): String? {
        if (seconds == null || !seconds.isFinite() || seconds < 0) return null
        return timestamp(seconds)
    }

    fun timestamp(seconds: Double): String {
        val total = floor(if (seconds.isFinite()) seconds.coerceAtLeast(0.0) else 0.0).toLong()
        val hours = total / 3600
        val minutes = (total % 3600) / 60
        val secs = total % 60
        return if (hours > 0) String.format(Locale.ROOT, "%d:%02d:%02d", hours, minutes, secs)
        else String.format(Locale.ROOT, "%d:%02d", minutes, secs)
    }

    /**
     * How much time something takes up, which never reads like a time of day: "10.2 s" or "4 s".
     */
    fun length(seconds: Double): String {
        val tenths = (max(0.0, seconds) * 10).roundToLong()
        if (tenths < 600) {
            val part = if (tenths % 10 == 0L) "" else ".${tenths % 10}"
            return "${tenths / 10}$part s"
        }
        val total = max(0.0, seconds).roundToLong()
        val parts = listOf(total / 3600 to "h", total % 3600 / 60 to "min", total % 60 to "s")
        val first = parts.indexOfFirst { it.first > 0 }
        return parts
            .drop(first)
            .take(2)
            .filter { it.first > 0 }
            .joinToString(" ") { "${it.first} ${it.second}" }
    }

    /** A timestamp with tenths, for a time that is being dragged. */
    fun precise(seconds: Double): String {
        val tenths = floor(max(0.0, seconds) * 10 + 1e-6).toLong()
        return timestamp(tenths / 10.0) + "." + tenths % 10
    }

    fun count(value: Int): String {
        var scaled = BigDecimal(value)
        var suffix = ""
        for (next in listOf("K", "M", "B")) {
            if (scaled.abs().setScale(1, RoundingMode.HALF_EVEN) < thousand) break
            scaled = scaled.movePointLeft(3)
            suffix = next
        }
        return decimal("0.#").format(scaled) + suffix
    }

    fun relative(
        date: Instant,
        now: Instant = Instant.now(),
        zone: ZoneId = ZoneId.systemDefault(),
        firstDayOfWeek: DayOfWeek = WeekFields.of(Locale.getDefault()).firstDayOfWeek,
    ): String {
        val interval = Duration.between(date, now).toMillis() / 1000.0
        if (interval < 60 && interval > -60) return "Just now"
        val destination = date.atZone(zone)
        val reference =
            destination.plusSeconds((abs(interval) + 0.5).toLong() * interval.sign.toLong())
        val (unit, value) = largestComponent(reference, destination) ?: return "Just now"
        val (alignedUnit, alignedValue) =
            if (unit == ChronoUnit.HOURS || unit == ChronoUnit.MINUTES) {
                rounded(unit, value, reference, destination)
            } else {
                aligned(unit, reference, destination, firstDayOfWeek) ?: (unit to value)
            }
        return phrase(alignedUnit, alignedValue)
    }

    fun percentage(value: Double): String {
        val fraction = if (value > 1) value / 100 else value
        if (fraction.isNaN()) return "NaN%"
        if (fraction.isInfinite()) return if (fraction > 0) "∞%" else "-∞%"
        return decimal("#,##0.#").format(BigDecimal.valueOf(fraction).movePointRight(2)) + "%"
    }

    fun flag(regionCode: String): String? {
        val upper = regionCode.uppercase()
        if (upper.length != 2 || !upper.all { it in 'A'..'Z' }) return null
        return upper.map { String(Character.toChars(127397 + it.code)) }.joinToString("")
    }

    fun regionName(code: String, locale: Locale = Locale.getDefault()): String {
        val upper = code.uppercase()
        val name =
            try {
                Locale.Builder().setRegion(upper).build().getDisplayCountry(locale)
            } catch (_: IllformedLocaleException) {
                return code
            }
        return if (name.isEmpty() || name == upper) code else name
    }

    fun byteCount(bytes: Long): String {
        if (bytes == 0L) return "Zero KB"
        if (bytes == 1L || bytes == -1L) return "$bytes byte"
        if (bytes in -999L..999L) return "$bytes bytes"
        val units = listOf("KB", "MB", "GB", "TB", "PB", "EB")
        val scaled =
            units.indices.map {
                BigDecimal(bytes)
                    .movePointLeft(3 * (it + 1))
                    .setScale(minOf(it, 2), RoundingMode.HALF_UP)
            }
        val index = scaled.indexOfFirst { it.abs() < thousand }
        return "${scaled[index].stripTrailingZeros().toPlainString()} ${units[index]}"
    }

    private val thousand = BigDecimal(1000)

    private val relativeUnits =
        listOf(
            ChronoUnit.YEARS,
            ChronoUnit.MONTHS,
            ChronoUnit.WEEKS,
            ChronoUnit.DAYS,
            ChronoUnit.HOURS,
            ChronoUnit.MINUTES,
        )

    private fun decimal(pattern: String) = DecimalFormat(pattern, DecimalFormatSymbols(Locale.US))

    private fun largestComponent(from: ZonedDateTime, to: ZonedDateTime): Pair<ChronoUnit, Long>? =
        relativeUnits.firstNotNullOfOrNull { unit ->
            unit.between(from, to).takeIf { it != 0L }?.let { unit to it }
        }

    private fun rounded(
        unit: ChronoUnit,
        value: Long,
        reference: ZonedDateTime,
        destination: ZonedDateTime,
    ): Pair<ChronoUnit, Long> {
        val smaller = if (unit == ChronoUnit.HOURS) ChronoUnit.MINUTES else ChronoUnit.SECONDS
        val rest = smaller.between(reference.plus(value, unit), destination)
        val roundedValue = if (abs(rest) * 2 >= 60) value + rest.sign else value
        val carried = largestComponent(destination.minus(roundedValue, unit), destination)
        return if (carried != null && carried.first != unit) carried else unit to roundedValue
    }

    private fun aligned(
        unit: ChronoUnit,
        reference: ZonedDateTime,
        destination: ZonedDateTime,
        firstDayOfWeek: DayOfWeek,
    ): Pair<ChronoUnit, Long>? {
        val day = reference.toLocalDate()
        val start =
            when (unit) {
                ChronoUnit.YEARS -> day.withDayOfYear(1)
                ChronoUnit.MONTHS -> day.withDayOfMonth(1)
                ChronoUnit.WEEKS -> day.with(TemporalAdjusters.previousOrSame(firstDayOfWeek))
                else -> day
            }.atStartOfDay(reference.zone)
        val anchor = if (reference < destination) start else start.plus(1, unit).minusSeconds(1)
        return largestComponent(anchor, destination)
    }

    private fun phrase(unit: ChronoUnit, value: Long): String {
        val count = abs(value)
        val past = value < 0
        val name =
            when (unit) {
                ChronoUnit.YEARS -> "yr"
                ChronoUnit.MONTHS -> "mo"
                ChronoUnit.WEEKS -> "wk"
                ChronoUnit.DAYS -> "days"
                ChronoUnit.HOURS -> "hr"
                else -> "min"
            }
        if (count == 1L && unit == ChronoUnit.DAYS) return if (past) "yesterday" else "tomorrow"
        if (count == 1L && unit != ChronoUnit.HOURS && unit != ChronoUnit.MINUTES) {
            val whole =
                when (unit) {
                    ChronoUnit.YEARS -> "year"
                    ChronoUnit.MONTHS -> "month"
                    else -> "week"
                }
            return if (past) "last $whole" else "next $whole"
        }
        return if (past) "$count $name ago" else "in $count $name"
    }
}
