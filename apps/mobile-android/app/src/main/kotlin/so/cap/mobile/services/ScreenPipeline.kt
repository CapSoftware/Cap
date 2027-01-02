package so.cap.mobile.services

import android.content.Context
import android.media.projection.MediaProjection
import kotlin.coroutines.cancellation.CancellationException
import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.nanoseconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import so.cap.media.CaptureClock
import so.cap.media.CaptureHeat
import so.cap.media.ScreenCapture
import so.cap.media.ScreenSize
import so.cap.media.SegmentWriter
import so.cap.media.SegmentWriterException

internal class ScreenPipeline
private constructor(
    val writer: SegmentWriter,
    private val capture: ScreenCapture,
    private val heat: CaptureHeat,
) {
    fun begin(start: RecordingStart) = capture.begin(start.atNs, start.settleNs)

    suspend fun finish(stopUs: Long): Result<Double> {
        heat.stop()
        val finished = CompletableDeferred<Result<Double>>()
        capture.stop { writer.finish(stopUs, finished::complete) }
        return finished.await()
    }

    fun cancel(cancelled: () -> Unit) {
        heat.stop()
        capture.stop { writer.cancel(cancelled) }
    }

    companion object {
        fun open(
            context: Context,
            projection: MediaProjection,
            size: ScreenSize,
            fps: Int,
            writer: SegmentWriter,
            onFailure: () -> Unit,
        ): ScreenPipeline {
            val capture =
                try {
                    ScreenCapture(
                        projection,
                        size,
                        context.resources.configuration.densityDpi,
                        fps,
                        writer,
                        onFailure,
                    )
                } catch (_: IllegalStateException) {
                    writer.cancel()
                    throw SegmentWriterException(SegmentWriterException.Reason.CANT_ENCODE)
                }
            return ScreenPipeline(writer, capture, CaptureHeat(context, writer))
        }
    }
}

internal class RecordingStart(val atNs: Long, val settleNs: Long)

// Everything slow happens before zero: the projection, the encoders, the renderer and the
// microphone. What is left at zero is letting pictures and sound through.
internal class RecordingCountdown(private val length: Duration) {
    private val zeroNs = CaptureClock.nowNs() + length.inWholeNanoseconds

    val counts = length > Duration.ZERO

    fun untilMicrophone(): Duration = left() - MICROPHONE_LEAD

    // Android takes its time to slide a notice away, and the first pictures would show it.
    fun untilNoticeGoes(): Duration = left() - NOTICE_LEAD

    // The countdown over other apps goes a little early. Recording waits for it, however long it
    // takes a busy phone.
    fun untilOverlayClears(): Duration = left() - OVERLAY_LEAD

    fun left(): Duration = (zeroNs - CaptureClock.nowNs()).nanoseconds

    // Prepared late, or not counted down at all: recording begins now. Otherwise it begins at
    // zero, however late this code runs, because pictures and sound were already being held.
    fun start(readyNs: Long): RecordingStart =
        RecordingStart(if (counts) maxOf(zeroNs, readyNs) else readyNs, SCREEN_CLEARS_NS)

    companion object {
        private val MICROPHONE_LEAD = 700.milliseconds
        private val NOTICE_LEAD = 1_300.milliseconds
        val OVERLAY_LEAD = 600.milliseconds
        // When recording begins Cap's own page may still be changing from its countdown, or
        // Android's question is still fading. Either takes a few frames. Until then the first clean
        // picture stands in, stamped at zero, so no time and no sound is lost.
        private const val SCREEN_CLEARS_NS = 250_000_000L
    }
}

// Work that opens something can finish after the coroutine waiting for it was cancelled. The
// result is then released instead of being left open with nobody holding it.
internal suspend fun <T : Any> opening(release: (T) -> Unit, open: () -> T): T {
    var opened: T? = null
    try {
        withContext(Dispatchers.Default + NonCancellable) { opened = open() }
    } catch (cancelled: CancellationException) {
        opened?.let(release)
        throw cancelled
    }
    return checkNotNull(opened)
}
