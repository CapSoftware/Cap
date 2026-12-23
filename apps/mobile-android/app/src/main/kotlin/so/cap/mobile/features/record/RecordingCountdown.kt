package so.cap.mobile.features.record

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class RecordingCountdown(
    private val scope: CoroutineScope,
    private val tickMillis: Long = 1_000,
    private val dispatcher: CoroutineDispatcher = Dispatchers.Default,
) {
    var remaining by mutableStateOf<Int?>(null)
        private set

    /** When the recording starts. Null once it has. */
    var endsAtMillis by mutableStateOf<Long?>(null)
        private set

    private var job: Job? = null
    private var generation = 0

    fun start(seconds: Int, action: suspend () -> Unit): Boolean {
        if (remaining != null || job?.isActive == true) return false
        val version = ++generation
        job =
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                // Held until the action is done, so the clock runs into the recording without a
                // gap.
                endsAtMillis = System.currentTimeMillis() + seconds * tickMillis
                if (seconds > 0) {
                    remaining = seconds
                    // Playback and camera frames can monopolise the main looper for longer than
                    // the countdown, so its clock must not depend on that looper.
                    withContext(dispatcher) {
                        var current = seconds
                        while (current > 0) {
                            delay(tickMillis)
                            current--
                            remaining = if (current == 0) null else current
                        }
                    }
                }
                if (version != generation) return@launch
                action()
                if (version == generation) endsAtMillis = null
            }
        return true
    }

    fun cancel() {
        generation++
        job?.cancel()
        job = null
        remaining = null
        endsAtMillis = null
    }
}
