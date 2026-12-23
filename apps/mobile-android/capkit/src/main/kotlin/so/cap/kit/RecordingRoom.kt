package so.cap.kit

/** How much more can be recorded before the phone is full. */
object RecordingRoom {
    private const val BYTES_PER_MINUTE = (4_000_000L + 96_000L) / 8 * 60
    private const val KEPT_FREE = 100L * 1024 * 1024
    private const val WORTH_SAYING = 10

    fun minutes(freeBytes: Long): Int =
        ((freeBytes - KEPT_FREE).coerceAtLeast(0) / BYTES_PER_MINUTE).toInt()

    /** Minutes left when there are few enough to change what someone does next, else null. */
    fun warning(freeBytes: Long): Int? = minutes(freeBytes).takeIf { it < WORTH_SAYING }
}
