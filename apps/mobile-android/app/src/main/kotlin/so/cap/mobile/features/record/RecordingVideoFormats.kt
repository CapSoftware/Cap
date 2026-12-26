package so.cap.mobile.features.record

import kotlin.math.min
import so.cap.kit.RecordingJob

object RecordingVideoFormats {
    fun camera(
        quality: Int,
        framesPerSecond: Int,
        landscape: Boolean,
        capFrameRate: (Int, Int, Int) -> Int?,
    ): RecordingJob.Format {
        return select(quality, framesPerSecond, capFrameRate) { candidate ->
            val short = candidate
            val long = candidate * 16 / 9
            if (landscape) long to short else short to long
        }
    }

    fun screen(
        displayWidth: Int,
        displayHeight: Int,
        quality: Int,
        framesPerSecond: Int,
        capFrameRate: (Int, Int, Int) -> Int?,
    ): RecordingJob.Format {
        return select(quality, framesPerSecond, capFrameRate) { candidate ->
            fit(displayWidth, displayHeight, candidate)
        }
    }

    private fun select(
        quality: Int,
        framesPerSecond: Int,
        capFrameRate: (Int, Int, Int) -> Int?,
        dimensions: (Int) -> Pair<Int, Int>,
    ): RecordingJob.Format {
        val qualities = listOf(1440, 1080, 720).filter { it <= quality }
        val rates = frameRates(framesPerSecond)
        var first: RecordingJob.Format? = null
        for (candidate in qualities) {
            val (width, height) = dimensions(candidate)
            for (rate in rates) {
                val format = RecordingJob.Format(width, height, rate)
                if (first == null) first = format
                val sustained = capFrameRate(width, height, rate) ?: continue
                return format.copy(fps = sustained)
            }
        }
        return first ?: RecordingJob.Format(720, 1280, 24)
    }

    private fun frameRates(requested: Int): List<Int> =
        if (requested >= 60) listOf(60, 30, 24) else listOf(30, 24)

    private fun fit(width: Int, height: Int, quality: Int): Pair<Int, Int> {
        val short = min(width, height)
        val long = maxOf(width, height)
        val wantedShort = quality
        val wantedLong = quality * 16 / 9
        if (short <= wantedShort && long <= wantedLong) return width to height
        val scale = min(wantedShort.toDouble() / short, wantedLong.toDouble() / long)
        val outWidth = even(width * scale)
        val outHeight = even(height * scale)
        return outWidth to outHeight
    }

    private fun even(value: Double): Int = (value.toInt() / 2) * 2
}
