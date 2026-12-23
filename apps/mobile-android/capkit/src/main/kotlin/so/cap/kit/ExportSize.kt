package so.cap.kit

import kotlin.math.roundToLong

/** How large an edited video will be, judged by what the same encoder needed to record it. */
object ExportSize {
    private const val SOUND = 128_000 / 8.0

    /**
     * Null when the recording says nothing about it. The bitrates are what the encoder aims for.
     */
    fun bytes(
        timeline: EditTimeline,
        recordedBytes: Long,
        recordedBitrate: Int,
        outputBitrate: Int,
        sound: Boolean,
    ): Long? {
        if (recordedBytes <= 0 || timeline.sourceDuration <= 0) return null
        val busy = recordedBytes / timeline.sourceDuration / recordedBitrate
        val picture = busy * outputBitrate * timeline.clips.sumOf { it.duration }
        val most = outputBitrate / 8.0 * timeline.outputDuration
        val voice = if (sound) SOUND * timeline.outputDuration else 0.0
        return (minOf(picture, most) + voice).roundToLong()
    }
}
