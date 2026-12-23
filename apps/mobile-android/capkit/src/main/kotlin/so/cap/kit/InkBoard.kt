package so.cap.kit

class InkBoard<T>(private val holdMillis: Long = 3_000L, private val fadeMillis: Long = 420L) {
    private class Batch {
        var since = Long.MAX_VALUE
        var quick = false
    }

    private class Mark<T>(val value: T, val batch: Batch)

    private var marks = emptyList<Mark<T>>()
    private var cleared = emptyList<Mark<T>>()
    private var batch = Batch()

    var fades = true
        private set

    val canUndo: Boolean
        get() = marks.any { !it.batch.quick } || cleared.isNotEmpty()

    val isEmpty: Boolean
        get() = marks.isEmpty()

    fun begin(nowMillis: Long) {
        if (going(batch, nowMillis)) batch = Batch() else batch.since = Long.MAX_VALUE
    }

    fun add(value: T) {
        cleared = emptyList()
        marks = marks + Mark(value, batch)
    }

    fun lift(nowMillis: Long) {
        batch.since = nowMillis
    }

    fun setFades(fades: Boolean, nowMillis: Long) {
        this.fades = fades
        if (fades && batch.since != Long.MAX_VALUE) batch.since = nowMillis
    }

    fun undo(): Boolean {
        if (cleared.isNotEmpty()) {
            batch = Batch()
            marks = marks + cleared.map { Mark(it.value, batch) }
            cleared = emptyList()
            return true
        }
        val last = marks.lastOrNull { !it.batch.quick } ?: return false
        marks = marks - last
        return true
    }

    fun clear(nowMillis: Long) {
        val going = marks.filterNot { it.batch.quick }
        if (going.isEmpty()) return
        cleared = going
        going.forEach {
            it.batch.quick = true
            it.batch.since = nowMillis
        }
        batch = Batch()
    }

    fun forget() {
        marks = emptyList()
        cleared = emptyList()
        batch = Batch()
    }

    fun draw(nowMillis: Long, each: (T, Float) -> Unit) {
        for (mark in marks) {
            val left = opacity(mark.batch, nowMillis)
            if (left > 0f) each(mark.value, left)
        }
    }

    fun nextChange(nowMillis: Long): Long? {
        marks = marks.filter { opacity(it.batch, nowMillis) > 0f }
        return marks
            .mapNotNull { startsAt(it.batch) }
            .minOrNull()
            ?.let {
                (it - nowMillis).coerceAtLeast(0)
            }
    }

    private fun startsAt(batch: Batch): Long? =
        when {
            batch.since == Long.MAX_VALUE -> null
            batch.quick -> batch.since
            fades -> batch.since + holdMillis
            else -> null
        }

    private fun going(batch: Batch, nowMillis: Long): Boolean =
        startsAt(batch)?.let { nowMillis >= it } == true

    private fun opacity(batch: Batch, nowMillis: Long): Float {
        val start = startsAt(batch) ?: return 1f
        val length = if (batch.quick) fadeMillis / 2 else fadeMillis
        return (1f - (nowMillis - start).toFloat() / length).coerceIn(0f, 1f)
    }
}
