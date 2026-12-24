package so.cap.media

import android.content.Context
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.projection.MediaProjection
import android.os.Handler
import android.os.Looper
import android.view.Display
import android.view.Surface
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

class ScreenSize(val width: Int, val height: Int) {
    companion object {
        private const val LONG_EDGE = 1920
        private const val SHORT_EDGE = 1080

        fun fitting(width: Int, height: Int): ScreenSize {
            val scale =
                minOf(
                    1.0,
                    LONG_EDGE.toDouble() / max(width, height),
                    SHORT_EDGE.toDouble() / min(width, height),
                )
            return ScreenSize(
                (width * scale).roundToInt() and 1.inv(),
                (height * scale).roundToInt() and 1.inv(),
            )
        }

        fun of(context: Context): ScreenSize {
            val display =
                context
                    .getSystemService(DisplayManager::class.java)
                    .getDisplay(Display.DEFAULT_DISPLAY)
            val mode = display.mode
            val turned =
                display.rotation == Surface.ROTATION_90 || display.rotation == Surface.ROTATION_270
            return if (turned) fitting(mode.physicalHeight, mode.physicalWidth)
            else fitting(mode.physicalWidth, mode.physicalHeight)
        }
    }
}

internal class FramePacer(fps: Int?) {
    private val frameNs = fps?.let { 1_000_000_000L / it }
    private val toleranceNs = frameNs?.let { min(MOST_TOLERANCE_NS, it / 4) } ?: 0
    private val firstHoldNs = if (fps == null) LONGEST_HOLD_NS else FIRST_HOLD_NS
    private var nextNs = 0L
    private var lastNs: Long? = null
    private var holdNs = firstHoldNs
    private var passed = 0

    var divisor = 1

    fun begin(timeNs: Long) {
        nextNs = timeNs
        admit(timeNs)
    }

    fun admit(timeNs: Long): Boolean {
        val interval = frameNs?.times(divisor)
        if (interval == null) {
            passed = (passed + 1) % divisor
            return passed == 0
        }
        if (timeNs < nextNs - toleranceNs) return false
        nextNs = max(nextNs + interval, timeNs + interval - toleranceNs)
        return true
    }

    // The display stamps a picture before it arrives. One that was on its way while the last was
    // being held is moved just after it: left out, it would be missing until the next hold.
    fun after(timeNs: Long): Long {
        val last = lastNs
        return if (frameNs == null || last == null) timeNs else max(timeNs, last + SHORTEST_NS)
    }

    // A still screen is one long picture. The first repeats come soon, so that an encoder can
    // sharpen what a sudden change left blurred, and then further apart.
    fun encoded(timeNs: Long, repeated: Boolean) {
        lastNs = timeNs
        holdNs = if (repeated) min(holdNs * 2, LONGEST_HOLD_NS) else firstHoldNs
    }

    fun holds(nowNs: Long): Boolean = lastNs.let { it == null || nowNs - it >= holdNs }

    fun holdDelayMillis(nowNs: Long): Long =
        lastNs?.let { max(0, (it + holdNs - nowNs + 999_999) / 1_000_000) } ?: LONGEST_HOLD_MILLIS

    companion object {
        const val LONGEST_HOLD_MILLIS = 500L
        private const val LONGEST_HOLD_NS = LONGEST_HOLD_MILLIS * 1_000_000
        private const val FIRST_HOLD_NS = 100_000_000L
        private const val SHORTEST_NS = 1_000_000L
        private const val MOST_TOLERANCE_NS = 8_000_000L
    }
}

class ScreenCapture(
    private val projection: MediaProjection,
    size: ScreenSize,
    densityDpi: Int,
    fps: Int,
    writer: SegmentWriter,
    onFailure: () -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    private val renderer = GlFrameRenderer()
    private var display: VirtualDisplay? = null
    private var stopped = false
    private val sight =
        object : MediaProjection.Callback() {
            override fun onCapturedContentVisibilityChanged(isVisible: Boolean) =
                renderer.setOutOfSight(!isVisible)
        }

    init {
        projection.registerCallback(sight, renderer.handler)
        renderer.encodeInto(writer, size.width, size.height)
        renderer.attachScreen(size.width, size.height, fps) { surface ->
            main.post {
                if (stopped) return@post
                display =
                    try {
                        projection.createVirtualDisplay(
                            "Cap",
                            size.width,
                            size.height,
                            densityDpi,
                            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                            surface,
                            null,
                            null,
                        )
                    } catch (_: RuntimeException) {
                        onFailure()
                        null
                    }
            }
        }
    }

    // Until this is called the newest picture is kept ready but nothing is encoded, so everything
    // slow has already happened by the time the recording begins.
    fun begin(atNs: Long, settleNs: Long) = renderer.begin(atNs, settleNs)

    fun stop(stopped: () -> Unit) {
        this.stopped = true
        projection.unregisterCallback(sight)
        display?.release()
        display = null
        renderer.stopEncoding {
            renderer.release()
            stopped()
        }
    }

    companion object {
        fun appAudio(
            projection: MediaProjection,
            onAudio: (pcm: ByteArray, timeUs: Long) -> Unit,
        ): MicrophoneCapture {
            val configuration =
                AudioPlaybackCaptureConfiguration.Builder(projection)
                    .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                    .addMatchingUsage(AudioAttributes.USAGE_GAME)
                    .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
                    .build()
            return MicrophoneCapture(onAudio, {}) { rate, mask, bufferBytes ->
                try {
                    AudioRecord.Builder()
                        .setAudioFormat(
                            AudioFormat.Builder()
                                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                                .setSampleRate(rate)
                                .setChannelMask(mask)
                                .build()
                        )
                        .setBufferSizeInBytes(bufferBytes)
                        .setAudioPlaybackCaptureConfig(configuration)
                        .build()
                } catch (_: SecurityException) {
                    null
                }
            }
        }
    }
}
