package so.cap.mobile.features.studio

import java.io.Closeable
import java.io.File
import java.io.IOException
import kotlin.math.max
import kotlin.math.min
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.isActive
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.plus
import kotlinx.coroutines.withContext
import so.cap.kit.HideFrames
import so.cap.kit.LumaFrame

/**
 * Frames for following a hidden area, small enough to compare quickly and still show letters.
 *
 * They are read in stretches between key frames, a few at once, and the latest are kept. Moving a
 * box a little then needs no reading at all, and [prepare] has the first seconds ready before a
 * finger has finished drawing.
 */
internal class FollowedFrames(private val file: File, scope: CoroutineScope) :
    HideFrames, Closeable {
    private class Stretch(val frames: Deferred<List<LumaFrame>>) {
        var bytes = 0L
    }

    private val readers = scope + SupervisorJob(scope.coroutineContext.job) + Dispatchers.Default
    private val idle =
        Channel<LumaReader>(AT_ONCE).apply { repeat(AT_ONCE) { trySend(LumaReader(file, WIDTH)) } }
    private val stretches = LinkedHashMap<Int, Stretch>(16, 0.75f, true)
    private val starts =
        readers.async(Dispatchers.IO, CoroutineStart.LAZY) {
            stretchStarts(file, LEAST_FRAMES, MOST_FRAMES)
        }
    private var preparing: Job? = null
    private var resting = false

    init {
        readers.coroutineContext.job.invokeOnCompletion { closeIdle() }
    }

    override suspend fun read(
        from: Double,
        to: Double,
        backwards: Boolean,
        each: (LumaFrame) -> Boolean,
    ) =
        withContext(Dispatchers.Default) {
            val starts = starts.await()
            val first = starts.stretchAt(from)
            val last = starts.stretchAt(to)
            val order = if (backwards) last downTo first else first..last
            for (index in order) {
                val frames = stretch(index, starts)
                for (ahead in 1 until AT_ONCE) {
                    val next = index + ahead * order.step
                    if (next in first..last) stretch(next, starts)
                }
                var wanted = frames.await()
                if (index == first)
                    wanted = wanted.drop(max(0, wanted.indexOfLast { it.time <= from + ON_SHOW }))
                if (index == last) wanted = wanted.takeWhile { it.time <= to + ON_SHOW }
                for (frame in if (backwards) wanted.asReversed() else wanted) {
                    if (!each(frame)) return@withContext
                }
            }
        }

    override fun prepare(from: Double) {
        preparing?.cancel()
        preparing = readers.launch {
            try {
                val starts = starts.await()
                for (index in starts.stretchAt(from)..starts.stretchAt(from + AHEAD)) {
                    stretch(index, starts).join()
                }
            } catch (_: IOException) {
                // Following the area meets the same failure and says so.
            }
        }
    }

    @Synchronized
    override fun release() {
        resting = true
        preparing?.cancel()
        stretches.values.removeAll { it.bytes > 0 }
        closeIdle()
    }

    override fun close() = readers.cancel()

    private fun closeIdle() {
        val closed = generateSequence { idle.tryReceive().getOrNull() }.toList()
        closed.forEach {
            it.close()
            idle.trySend(it)
        }
    }

    private suspend fun reading(work: suspend (LumaReader) -> Unit) {
        val reader = idle.receive()
        try {
            work(reader)
        } finally {
            if (resting || !readers.isActive) reader.close()
            idle.trySend(reader)
        }
    }

    @Synchronized
    private fun stretch(index: Int, starts: DoubleArray): Deferred<List<LumaFrame>> {
        resting = false
        stretches[index]
            ?.takeUnless { it.frames.isCancelled }
            ?.let {
                return it.frames
            }
        val end = starts.getOrNull(index + 1)?.minus(ON_SHOW) ?: Double.MAX_VALUE
        val reading =
            readers.async(start = CoroutineStart.LAZY) {
                val frames = mutableListOf<LumaFrame>()
                reading { reader ->
                    reader.read(starts[index], end) {
                        if (it.time >= starts[index] - ON_SHOW) frames += it
                        true
                    }
                }
                keep(index, frames.sumOf { it.luma.size.toLong() })
                frames
            }
        stretches[index] = Stretch(reading)
        reading.start()
        return reading
    }

    /** Lets go of what was used longest ago once there is too much. */
    @Synchronized
    private fun keep(index: Int, bytes: Long) {
        stretches[index]?.bytes = bytes
        val oldest = stretches.values.iterator()
        var size = stretches.values.sumOf { it.bytes }
        while (size > MOST_KEPT && oldest.hasNext()) {
            val stretch = oldest.next()
            if (stretch.bytes == 0L) continue
            size -= stretch.bytes
            oldest.remove()
        }
    }

    private fun DoubleArray.stretchAt(time: Double): Int {
        val found = binarySearch(time + ON_SHOW)
        return (if (found < 0) -found - 2 else found).coerceIn(0, lastIndex)
    }

    private companion object {
        const val WIDTH = 270
        const val AT_ONCE = 2
        const val LEAST_FRAMES = 60
        const val MOST_FRAMES = 150
        const val AHEAD = 8.0
        const val ON_SHOW = 0.001
        val MOST_KEPT = min(64_000_000L, Runtime.getRuntime().maxMemory() / 6)
    }
}
