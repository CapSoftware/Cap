package so.cap.media

import android.media.MediaCodec
import android.media.MediaFormat
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap

object VideoEncoderCapabilities {
    private data class Key(val width: Int, val height: Int, val framesPerSecond: Int)

    private val frameRates = ConcurrentHashMap<Key, Int>()

    fun capFrameRate(width: Int, height: Int, framesPerSecond: Int): Int? {
        if (width <= 0 || height <= 0 || framesPerSecond <= 0) return null
        val key = Key(width, height, framesPerSecond)
        val rate = frameRates.getOrPut(key) { probe(width, height, framesPerSecond) ?: 0 }
        return rate.takeIf { it > 0 }
    }

    fun bestFrameRate(width: Int, height: Int, framesPerSecond: Int): Int? =
        frameRateCandidates(framesPerSecond).firstNotNullOfOrNull {
            capFrameRate(width, height, it)
        }

    internal fun decideFrameRate(
        framesPerSecond: Int,
        encoderName: String,
        achievableUpper: Double?,
        supportsRate: (Int) -> Boolean,
    ): Int? {
        if (framesPerSecond <= 0) return null
        val softwareLimit =
            if (isSoftwareEncoder(encoderName)) minOf(framesPerSecond, SOFTWARE_FRAME_RATE_LIMIT)
            else framesPerSecond
        if (achievableUpper != null) {
            val capped = minOf(softwareLimit.toDouble(), achievableUpper).toInt()
            return capped.takeIf { it > 0 }
        }
        return if (supportsRate(softwareLimit)) softwareLimit else null
    }

    private fun frameRateCandidates(requested: Int): List<Int> =
        listOf(requested, 30, 24).filter { it <= requested }.distinct()

    private fun probe(width: Int, height: Int, framesPerSecond: Int): Int? {
        var codec: MediaCodec? = null
        return try {
            codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            val info = codec.codecInfo
            val capabilities =
                info.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC).videoCapabilities
                    ?: return null
            val achievable =
                try {
                    capabilities.getAchievableFrameRatesFor(width, height)
                } catch (_: RuntimeException) {
                    null
                }
            decideFrameRate(framesPerSecond, info.name, achievable?.upper) { rate ->
                try {
                    capabilities.areSizeAndRateSupported(width, height, rate.toDouble())
                } catch (_: RuntimeException) {
                    false
                }
            }
        } catch (_: IOException) {
            null
        } catch (_: RuntimeException) {
            null
        } finally {
            try {
                codec?.release()
            } catch (_: RuntimeException) {}
        }
    }

    private fun isSoftwareEncoder(name: String): Boolean {
        val lower = name.lowercase()
        return lower.startsWith("c2.android.") || lower.startsWith("omx.google.")
    }

    private const val SOFTWARE_FRAME_RATE_LIMIT = 30
}
