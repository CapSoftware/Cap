package so.cap.media

import java.io.IOException
import java.io.OutputStream
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicLong
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull

// Storage can stall for hundreds of milliseconds. Doing it here, in order and off the encoder's
// thread, means a slow write delays the next upload instead of the next frame.
internal class SegmentFiles(
    private val sink: SegmentSink,
    private val onSegment: (Segment) -> Unit,
    private val onFailure: () -> Unit,
) {
    private val executor = Executors.newSingleThreadExecutor { task ->
        Thread(task, "so.cap.media.SegmentFiles")
    }
    private val backlog = AtomicLong()
    @Volatile private var broken = false

    @Volatile
    var seconds = 0.0
        private set

    fun write(segment: Segment, content: (OutputStream) -> Unit, written: () -> Unit = {}) {
        val waiting = backlog.addAndGet(segment.bytes)
        executor.execute {
            if (!broken) {
                try {
                    if (waiting > MOST_WAITING) throw IOException("Storage is too slow")
                    sink.write(segment, content)
                    if (segment.track == SegmentTrack.VIDEO) seconds += segment.duration
                    onSegment(segment)
                } catch (_: IOException) {
                    broken = true
                    onFailure()
                }
            }
            backlog.addAndGet(-segment.bytes)
            written()
        }
    }

    fun flush(done: () -> Unit) = executor.execute(done)

    suspend fun flushed() {
        val reached = CompletableDeferred<Unit>()
        flush { reached.complete(Unit) }
        withTimeoutOrNull(2.seconds) { reached.await() }
    }

    fun close() {
        broken = true
        executor.execute {
            try {
                sink.close()
            } catch (_: IOException) {}
        }
        executor.shutdown()
    }

    private companion object {
        const val MOST_WAITING = 64L * 1024 * 1024
    }
}
