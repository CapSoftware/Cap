package so.cap.mobile.features.record

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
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

    fun start(seconds: Int, action: () -> Unit): Boolean {
        if (remaining != null) return false
        if (seconds <= 0) {
            action()
            return true
        }
        job = scope.launch {
            var current = seconds
            remaining = current
            while (current > 0) {
                delay(tickMillis)
                current--
                remaining = if (current == 0) null else current
            }
            action()
        }
        return true
    }

    fun cancel() {
        job?.cancel()
        job = null
        remaining = null
    }
}
