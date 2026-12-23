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

internal class FramePacer(fps: Int?, repeatsStillFrames: Boolean = false) {
    private val frameNs = fps?.let { 1_000_000_000L / it }
    private val toleranceNs = frameNs?.let { min(MOST_TOLERANCE_NS, it / 4) } ?: 0
    private var nextNs = 0L
    private var lastNs: Long? = null
    private var passed = 0

    val repeats = repeatsStillFrames && fps != null

    var divisor = 1

    private val intervalNs: Long?
        get() = frameNs?.times(divisor)

    private val lateNs: Long?
        get() = if (repeats) intervalNs?.div(2) else null

    fun begin(timeNs: Long) {
        nextNs = timeNs
        admit(timeNs)
    }

    fun admit(timeNs: Long): Boolean {
        val interval = intervalNs
        if (interval == null) {
            passed = (passed + 1) % divisor
            return passed == 0
        }
        if (timeNs < nextNs - toleranceNs) return false
        nextNs = max(nextNs + interval, timeNs + interval - toleranceNs)
        return true
    }

    fun encoded(timeNs: Long) {
        lastNs = timeNs
    }

    fun idle(nowNs: Long): Boolean = lastNs.let { it == null || nowNs - it >= IDLE_NS }

    fun held(nowNs: Long): Long? {
        val late = lateNs ?: return nowNs.takeIf(::idle)
        if (lastNs == null) return null
        val slot = nextNs
        if (nowNs < slot + late) return null
        admit(slot)
        return slot
    }

    fun repeatMissed(nowNs: () -> Long, encode: (Long) -> Boolean) {
        val wokeNs = nowNs()
        val interval = intervalNs
        if (
            lateNs != null &&
                lastNs != null &&
                interval != null &&
                wokeNs - nextNs > REPEAT_WINDOW_NS
        ) {
            nextNs += (wokeNs - nextNs - REPEAT_WINDOW_NS) / interval * interval
        }
        repeat((REPEAT_WINDOW_NS / (interval ?: REPEAT_WINDOW_NS)).toInt() + 1) {
            val slot = held(nowNs()) ?: return
            if (!encode(slot)) return
        }
    }

    fun holdDelayMillis(nowNs: Long): Long {
        val late = lateNs
        if (late != null && lastNs != null)
            return max(0, (nextNs + late - nowNs + 999_999) / 1_000_000)
        return lastNs?.let { max(0, (it + IDLE_NS - nowNs + 999_999) / 1_000_000) } ?: IDLE_MILLIS
    }

    companion object {
        const val IDLE_MILLIS = 500L
        private const val IDLE_NS = IDLE_MILLIS * 1_000_000
        private const val REPEAT_WINDOW_NS = IDLE_NS
        private const val MOST_TOLERANCE_NS = 8_000_000L
    }
}

class ScreenCapture(
    private val projection: MediaProjection,
    size: ScreenSize,
    densityDpi: Int,
    fps: Int,
    writer: SegmentWriter,
    repeatsStillFrames: Boolean = false,
    onFailure: () -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    private val renderer = GlFrameRenderer()
    private var display: VirtualDisplay? = null
    private var stopped = false

    init {
        renderer.encodeInto(writer, size.width, size.height)
        renderer.attachScreen(size.width, size.height, fps, repeatsStillFrames) { surface ->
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
