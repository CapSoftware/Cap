package so.cap.mobile.services

interface TimedRecordingState {
    val startedAt: Long
    val pausedAt: Long?
    val paused: Boolean

    fun elapsed(nowMillis: Long): Long
}
