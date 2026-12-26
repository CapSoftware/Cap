package so.cap.mobile.features.edit

import android.graphics.Bitmap
import android.os.Process
import android.util.Log
import androidx.core.graphics.createBitmap
import java.io.File
import java.io.IOException
import java.util.concurrent.ConcurrentSkipListSet
import java.util.concurrent.Executors
import kotlin.math.abs
import kotlin.math.roundToLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.FilmstripPlan
import so.cap.kit.ScrubPlan
import so.cap.mobile.features.studio.FrameDecoder
import so.cap.mobile.features.studio.FrameSampler
import so.cap.mobile.features.studio.FrameStore
import so.cap.mobile.features.studio.VideoSource

/**
 * Pictures large enough to stand in for the video, one for every screen refresh of a drag. They are
 * read around the hand while it rests and kept on disk, because taking one from there is many times
 * quicker than reaching it in the video, and no slower backwards than forwards.
 */
internal class ScrubPictures(
    private val source: VideoSource,
    private val file: File,
    private val duration: Double,
    private val width: Int,
    private val height: Int,
    scope: CoroutineScope,
) {
    private val hand = MutableStateFlow<Double?>(null)
    @Volatile private var hasMoved = false
    private val there = ConcurrentSkipListSet<Int>()
    @Volatile private var store: FrameStore? = null

    // The one on screen, the one before it that may still be drawn, and the one being filled.
    private val turns = Array(3) { createBitmap(width, height) }
    private var turn = 0

    init {
        scope.launch { fill() }
    }

    fun restAt(time: Double) {
        hand.value = time
    }

    /** Nothing is read under a moving finger: what is on screen needs the phone more. */
    fun move() {
        hasMoved = true
        hand.value = null
    }

    /** The time of the best picture for [time], see [ScrubPlan.best]. */
    fun best(time: Double, shown: Double): Double? =
        ScrubPlan.best(there, time, shown)?.let(FilmstripPlan::time)

    fun covers(time: Double): Boolean = best(time, time)?.let { abs(it - time) <= NEAR } == true

    /** Only from one thread. The picture is written over by the next one, unless it was [shown]. */
    fun picture(time: Double): Bitmap? = store?.read(FilmstripPlan.slot(time, 1), turns[turn])

    fun shown() {
        turn = (turn + 1) % turns.size
    }

    private suspend fun fill() {
        val thread = Executors.newSingleThreadExecutor { Thread(it, "edit-scrub") }
        var decoder: FrameDecoder? = null
        try {
            withContext(thread.asCoroutineDispatcher()) {
                Process.setThreadPriority(Process.THREAD_PRIORITY_BACKGROUND)
                val disk = FrameStore(file, width, height)
                there += disk.slots
                store = disk
                hand.filterNotNull().first()
                val reader = FrameDecoder.open(source, spare = true) ?: return@withContext
                decoder = reader
                val sampler = FrameSampler(width, height)
                val tried = there.toHashSet()
                val groups = HashMap<Int, Long>()
                while (true) {
                    ensureActive()
                    val at = hand.filterNotNull().first()
                    if (disk.size > MOST_BYTES) return@withContext
                    val next =
                        ScrubPlan.next(
                            duration,
                            at,
                            { it in tried },
                            {
                                groups.getOrPut(it) { reader.group(micros(FilmstripPlan.time(it))) }
                            },
                            if (hasMoved) ScrubPlan.REACH else ScrubPlan.FIRST_REACH,
                        )
                    if (next == null) {
                        hand.first { it != at }
                        continue
                    }
                    val slots = next.slots
                    val times = LongArray(slots.size) { micros(FilmstripPlan.time(slots[it])) }
                    var given = 0
                    val tolerance = if (next.areKeys) KEY_SLACK else 0
                    reader.read(times, tolerance, sampler, { isActive && hand.value != null }) {
                        index,
                        picture ->
                        disk.write(slots[index], picture)
                        there += slots[index]
                        given = index + 1
                    }
                    tried += if (hand.value != null) slots else slots.take(given)
                }
            }
        } catch (_: IllegalStateException) {
            Log.w(TAG, "The decoder for scrubbing stopped")
        } catch (_: IOException) {
            Log.w(TAG, "The pictures for scrubbing can't be read")
        } finally {
            thread.execute { decoder?.close() }
            thread.shutdown()
        }
    }

    private fun micros(seconds: Double) = (seconds * 1_000_000).roundToLong()

    private companion object {
        const val TAG = "ScrubPictures"
        const val NEAR = ScrubPlan.STEP / FilmstripPlan.SLOTS_PER_SECOND.toDouble()
        const val KEY_SLACK = 1_000_000L * ScrubPlan.STEP / FilmstripPlan.SLOTS_PER_SECOND
        const val MOST_BYTES = 64L shl 20
    }
}
