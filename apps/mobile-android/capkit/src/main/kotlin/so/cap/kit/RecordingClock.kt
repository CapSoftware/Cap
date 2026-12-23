package so.cap.kit

class RecordingClock(startedAtMillis: Long) {
    private var begun = false

    var pausedAt: Long? = null
        private set

    var startedAt: Long = startedAtMillis
        private set

    val isPaused: Boolean
        get() = pausedAt != null

    fun begin(atMillis: Long) {
        if (begun) return
        begun = true
        startedAt = atMillis
        if (pausedAt != null) pausedAt = atMillis
    }

    fun pause(nowMillis: Long): Boolean {
        if (pausedAt != null) return false
        pausedAt = nowMillis
        return true
    }

    fun resume(nowMillis: Long): Boolean {
        val since = pausedAt ?: return false
        startedAt += nowMillis - since
        pausedAt = null
        return true
    }

    fun elapsed(nowMillis: Long): Long = (pausedAt ?: nowMillis) - startedAt
}
