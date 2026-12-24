package so.cap.mobile.features.analytics

import so.cap.kit.TrendLabels

// How far a change of range has come when the last of the old labels is gone. One that takes the
// place of another only starts to show after it.
internal const val HANDOVER = 0.3f

internal fun leaving(settled: Float): Float = (1f - settled / HANDOVER).part()

internal fun arriving(settled: Float): Float = ((settled - HANDOVER) / HANDOVER).part()

internal fun Float.part(): Float = coerceIn(0f, 1f)

internal class DateRow(val names: List<String>, val times: DoubleArray, val widths: FloatArray)

internal class DateSpace(val left: Float, val plot: Float, val width: Float, val gap: Float)

internal class PlacedDate(
    val index: Int,
    val isOld: Boolean,
    val start: Float,
    val end: Float,
    val alpha: Float,
) {
    fun roomTo(other: PlacedDate): Float = maxOf(other.start - end, start - other.end)

    fun faded(part: Float) = PlacedDate(index, isOld, start, end, alpha * part)
}

// The dates of both ranges while one turns into the other. An old date that no new one comes near
// may stay until its day has left the chart, and a new one with room shows at once. Where two would
// meet, the old one is gone before the new one starts.
internal fun placedDates(
    row: DateRow,
    old: DateRow?,
    shape: TrendShape,
    space: DateSpace,
    settled: Float,
    isNarrowing: Boolean,
): List<PlacedDate> {
    if (old == null) return placed(row, false, shape::position, space, 1f)
    val stays = row.isSameLast(old)
    val gone = if (isNarrowing) (settled - 0.6f) / 0.25f else (settled - 0.15f) / 0.3f
    val before = placed(old, true, shape::oldPosition, space, 1f - gone.part())
    val after = placed(row, false, shape::position, space, (settled / 0.2f).part())
    fun PlacedDate.meets(others: List<PlacedDate>): Float =
        others.maxOfOrNull { (2f - roomTo(it) / space.gap).part() } ?: 0f
    fun PlacedDate.isLastOf(row: DateRow) = index == row.names.lastIndex
    val leavers = if (stays) before.filterNot { it.isLastOf(old) } else before
    val comers = if (stays) after.filterNot { it.isLastOf(row) } else after
    return buildList {
        leavers.forEach { add(it.faded(1f - it.meets(comers) * (1f - leaving(settled)))) }
        comers.forEach { add(it.faded(1f - it.meets(leavers) * (1f - arriving(settled)))) }
        if (stays) placed(row, false, shape::position, space, 1f).lastOrNull()?.let(::add)
    }
        .filter { it.alpha > 0f }
}

private fun DateRow.isSameLast(other: DateRow): Boolean =
    names.isNotEmpty() &&
        names.last() == other.names.lastOrNull() &&
        times.last() == other.times.last()

// A date travels with its day. While the days are close together only every second, fourth or
// eighth is named, counted from the last, and the others join as soon as there is room. A day that
// has just left the chart gives way to every date nearer to it.
private fun placed(
    row: DateRow,
    isOld: Boolean,
    place: (Double) -> Float,
    space: DateSpace,
    alpha: Float,
): List<PlacedDate> {
    val last = row.names.lastIndex
    if (alpha <= 0f || last < 0) return emptyList()
    val outside = FloatArray(last + 1)
    val starts = FloatArray(last + 1)
    for (index in 0..last) {
        val position = place(row.times[index])
        outside[index] = maxOf(-position, position - 1f, 0f).let { if (it < ROUNDING) 0f else it }
        starts[index] =
            TrendLabels.place(space.left + space.plot * position, row.widths[index], space.width)
    }
    fun part(room: Float): Float {
        val least = space.gap / 3
        return ((room - least) / (space.gap - least) * 1.01f).part()
    }
    fun roomBetween(step: Int): Float {
        var room = Float.POSITIVE_INFINITY
        var end = Float.NEGATIVE_INFINITY
        for (index in (last % step)..last step step) {
            if (outside[index] > 0f) continue
            room = minOf(room, starts[index] - end)
            end = starts[index] + row.widths[index]
        }
        return room
    }
    fun roomOutside(index: Int): Float =
        (0..last)
            .filter { outside[it] < outside[index] }
            .minOfOrNull {
                maxOf(
                    starts[it] - starts[index] - row.widths[index],
                    starts[index] - starts[it] - row.widths[it],
                )
            } ?: Float.POSITIVE_INFINITY
    return (0..last).mapNotNull { index ->
        val near = (1f - outside[index] * 12f).part()
        val fromLast = last - index
        val room =
            when {
                near <= 0f -> return@mapNotNull null
                outside[index] > 0f -> part(roomOutside(index))
                fromLast == 0 -> 1f
                else -> part(roomBetween(fromLast.takeLowestOneBit()))
            }
        PlacedDate(
            index,
            isOld,
            starts[index],
            starts[index] + row.widths[index],
            alpha * near * room * room,
        )
    }
}

private const val ROUNDING = 1e-3f
