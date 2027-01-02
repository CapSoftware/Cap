package so.cap.media

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

internal class Drain(private val scope: CoroutineScope, private val release: () -> Unit) {
    private var completion: ((Result<Double>) -> Unit)? = null
    private var deadline: Job? = null

    fun start(pendingUs: Long, completion: (Result<Double>) -> Unit, keep: suspend () -> Double) {
        this.completion = completion
        deadline = scope.launch {
            delay(deadlineMillis(pendingUs))
            val kept = keep()
            end(
                Result.failure(
                    SegmentWriterException(SegmentWriterException.Reason.UNFINISHED, kept)
                )
            )
        }
    }

    fun end(result: Result<Double>) {
        val pending = completion ?: return
        completion = null
        deadline?.cancel()
        release()
        pending(result)
    }

    companion object {
        private const val FLOOR_MILLIS = 2_000L
        private const val SLOWDOWN = 2

        fun deadlineMillis(pendingUs: Long): Long =
            FLOOR_MILLIS + SLOWDOWN * maxOf(0L, pendingUs) / 1_000
    }
}
