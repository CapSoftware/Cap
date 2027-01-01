package so.cap.kit

class RecordingClock(startedAtMillis: Long) {
    var pausedAt: Long? = null
        private set

    var startedAt: Long = startedAtMillis
        private set

    val isPaused: Boolean
        get() = pausedAt != null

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
