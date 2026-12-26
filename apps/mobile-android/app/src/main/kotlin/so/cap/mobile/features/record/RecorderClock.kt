package so.cap.mobile.features.record

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import kotlinx.coroutines.delay

/** What the dial is timing. The hand and the number both follow it, so they can never disagree. */
internal sealed interface DialClock {
    data class Resting(val seconds: Int) : DialClock

    data class Counting(val endsAtMillis: Long) : DialClock {
        fun leftMillis(nowMillis: Long = System.currentTimeMillis()): Long =
            (endsAtMillis - nowMillis).coerceAtLeast(0)
    }

    /** [key] changes when the recording it reads from does; the lambda alone can't be compared. */
    class Running(
        private val key: Any,
        val paused: Boolean,
        val elapsedMillis: () -> Long,
    ) : DialClock {
        override fun equals(other: Any?): Boolean =
            other is Running && other.key == key && other.paused == paused

        override fun hashCode(): Int = key.hashCode() * 31 + paused.hashCode()
    }

    /** The recording is over. [fraction] is how much of it has reached the server. */
    data class Filling(val seconds: Long, val fraction: Float) : DialClock
}

internal fun DialClock.seconds(): Long =
    when (this) {
        is DialClock.Resting -> seconds.toLong()
        // It holds at one until the recording really begins, which a slow phone takes a moment
        // over.
        is DialClock.Counting -> ((leftMillis() + 999) / 1000).coerceAtLeast(1)
        is DialClock.Running -> elapsedMillis() / 1000
        is DialClock.Filling -> seconds
    }

private fun DialClock.untilNextSecond(): Long? =
    when (this) {
        is DialClock.Counting -> leftMillis().let { if (it == 0L) null else (it - 1) % 1000 + 1 }
        is DialClock.Running -> if (paused) null else 1000 - elapsedMillis() % 1000
        else -> null
    }

// Remembered by the clock, so the first frame of a recording already counts from zero.
@Composable
internal fun rememberDialSeconds(clock: DialClock): State<Long> {
    val seconds = remember(clock) { mutableLongStateOf(clock.seconds()) }
    LaunchedEffect(clock) {
        while (true) {
            seconds.longValue = clock.seconds()
            delay(clock.untilNextSecond() ?: break)
        }
    }
    return seconds
}

fun recordingClock(seconds: Long): String {
    val hours = seconds / 3_600
    val minutes = seconds % 3_600 / 60
    val rest = seconds % 60
    return if (hours > 0) "%d:%02d:%02d".format(hours, minutes, rest)
    else "%d:%02d".format(minutes, rest)
}
