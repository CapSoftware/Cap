package so.cap.mobile.baselineprofile

import androidx.benchmark.macro.ExperimentalMetricApi
import androidx.benchmark.macro.Metric.CaptureInfo
import androidx.benchmark.macro.Metric.Measurement
import androidx.benchmark.macro.TraceMetric
import androidx.benchmark.traceprocessor.TraceProcessor

/**
 * Milliseconds each drawn frame kept the app busy: the main thread's frame and the render thread's
 * draw, without the render thread's wait for a free buffer.
 *
 * FrameTimingMetric counts that wait. An emulator shows frames a refresh late for whole runs, so
 * the wait fills the frame and every frame reads as janky however little the app did.
 */
@OptIn(ExperimentalMetricApi::class)
internal class FrameWorkMetric : TraceMetric() {
    private class Slice(val name: String, val ts: Long, val dur: Long)

    override fun getMeasurements(
        captureInfo: CaptureInfo,
        traceSession: TraceProcessor.Session,
    ): List<Measurement> {
        fun slices(glob: String) =
            traceSession
                .query(
                    "SELECT slice.name AS name, slice.ts AS ts, slice.dur AS dur " +
                        "FROM slice JOIN thread_track ON slice.track_id = thread_track.id " +
                        "JOIN thread USING (utid) JOIN process USING (upid) " +
                        "WHERE process.name = '${captureInfo.targetPackageName}' " +
                        "AND slice.name GLOB '$glob' AND slice.dur > 0 ORDER BY slice.ts"
                )
                .map { Slice(it.string("name"), it.long("ts"), it.long("dur")) }
                .toList()
        val frames = slices("Choreographer#doFrame *").associateBy { it.name.substringAfter(' ') }
        val waits = slices("dequeueBuffer")
        val work =
            slices("DrawFrames *").mapNotNull { draw ->
                val frame = frames[draw.name.substringAfter(' ')] ?: return@mapNotNull null
                val waited =
                    waits.filter { it.ts in draw.ts..draw.ts + draw.dur }.sumOf { it.dur }
                (frame.dur + draw.dur - waited) / 1_000_000.0
            }
        return if (work.isEmpty()) emptyList() else listOf(Measurement("frameWorkMs", work))
    }
}
