package so.cap.mobile.features.record

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

class RecordingCountdown(
    private val scope: CoroutineScope,
    private val tickMillis: Long = 900,
) {
    var remaining by mutableStateOf<Int?>(null)
        private set

    private var job: Job? = null
    private var generation = 0

    fun start(seconds: Int, action: suspend () -> Unit): Boolean {
        if (remaining != null || job?.isActive == true) return false
        val version = ++generation
        job =
            // Playback and camera frames can monopolise the main looper for longer than the
            // countdown, so its clock must not depend on that looper.
            scope.launch(Dispatchers.Default, start = CoroutineStart.UNDISPATCHED) {
                if (seconds > 0) {
                    var current = seconds
                    remaining = current
                    while (current > 0) {
                        delay(tickMillis)
                        current--
                        remaining = if (current == 0) null else current
                    }
                }
                if (version != generation) return@launch
                action()
            }
        return true
    }

    fun cancel() {
        generation++
        job?.cancel()
        job = null
        remaining = null
    }
}
