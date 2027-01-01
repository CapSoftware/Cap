package so.cap.media

import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class StudioTrackFilesTest {
    @Test
    fun assemblingASparseScreenDoesNotRepeatTheLastGap() {
        assertAssembledDuration((0..29) + 59, stopUs = null)
    }

    @Test
    fun aStillScreenHoldsItsLastFrameUntilStop() {
        assertAssembledDuration((0..29).toList(), stopUs = 3_000_000L)
    }

    private fun assertAssembledDuration(frames: List<Int>, stopUs: Long?) {
        val cache = InstrumentationRegistry.getInstrumentation().targetContext.cacheDir
        val directory = File(cache, "sparse-screen").apply { mkdirs() }
        val format = VideoFormat(320, 568, 30, 500_000)
        val finished = CompletableFuture<Result<Double>>()
        val writer =
            SegmentWriter(
                directory,
                format,
                false,
                onSegment = {},
                onFailure = { finished.completeExceptionally(it) },
            )
        val surface = PatternSurface(writer.inputSurface, format.width, format.height)
        try {
            for (frame in frames) {
                surface.draw(frame, (frame + 30) * 1_000_000_000L / 30)
            }
            writer.finish(stopUs, finished::complete)
            val duration = finished.get(30, TimeUnit.SECONDS).getOrThrow()
            assertEquals(2.0, duration, 0.04)
            val video = File(directory, "joined.mp4")
            val out = File(directory, "screen.mp4")
            assertTrue(TrackFiles.join(directory, SegmentTrack.VIDEO, video))

            TrackFiles.mux(listOf(video), out, duration)

            assertEquals(duration, TrackFiles.videoDuration(out), 0.04)
        } finally {
            surface.release()
            directory.deleteRecursively()
        }
    }
}
