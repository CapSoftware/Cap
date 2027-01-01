package so.cap.media

import android.media.MediaExtractor
import android.media.MediaFormat
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import kotlin.math.PI
import kotlin.math.sin
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class StudioMuxSamplesTest {
    @Test
    fun aSparseLastPictureAndItsSoundSurviveAssembly() {
        val directory = outputDirectory("studio-mux")
        val format = VideoFormat(320, 568, 30, 500_000)
        val finished = CompletableFuture<Result<Double>>()
        val writer =
            SegmentWriter(
                directory,
                format,
                audio = true,
                onSegment = {},
                onFailure = { finished.completeExceptionally(it) },
            )
        val surface = PatternSurface(writer.inputSurface, format.width, format.height)
        try {
            val tone = ByteBuffer.allocate(1920).order(ByteOrder.LITTLE_ENDIAN)
            repeat(960) { tone.putShort((8_000 * sin(2 * PI * it / 96)).toInt().toShort()) }
            repeat(30) { frame ->
                surface.draw(frame, 1_000_000_000L + frame * 1_000_000_000L / 30)
                writer.appendAudio(tone.array(), 1_000_000L + frame * 20_000L)
            }
            surface.draw(59, 1_000_000_000L + 59_000_000_000L / 30, bright = true)
            writer.finish(null, finished::complete)
            val duration = finished.get(30, TimeUnit.SECONDS).getOrThrow()
            assertEquals(2.0, duration, 0.001)
            val video = File(directory, "video.mp4")
            val audio = File(directory, "audio.mp4")
            val out = File(directory, "assembled.mp4")
            assertTrue(TrackFiles.join(directory, SegmentTrack.VIDEO, video))
            assertTrue(TrackFiles.join(directory, SegmentTrack.AUDIO, audio))

            TrackFiles.mux(listOf(video, audio), out, duration)

            assertEquals(31, assertSamplesMatch(video, out, MediaFormat.MIMETYPE_VIDEO_AVC))
            assertTrue(assertSamplesMatch(audio, out, MediaFormat.MIMETYPE_AUDIO_AAC) > 0)
            assertEquals(duration, TrackFiles.videoDuration(out), 0.001)
        } finally {
            surface.release()
        }
    }

    private fun assertSamplesMatch(input: File, output: File, mime: String): Int {
        val source = MediaExtractor()
        val assembled = MediaExtractor()
        try {
            source.setDataSource(input.path)
            source.selectTrack(0)
            assembled.setDataSource(output.path)
            assembled.selectTrack(
                (0 until assembled.trackCount).single {
                    assembled.getTrackFormat(it).getString(MediaFormat.KEY_MIME) == mime
                }
            )
            val buffer = ByteBuffer.allocate(512 * 1024)
            val hash = MessageDigest.getInstance("SHA-256")
            fun sample(track: MediaExtractor): ByteArray {
                buffer.clear()
                val size = track.readSampleData(buffer, 0)
                assertTrue(size > 0)
                buffer.position(0).limit(size)
                hash.update(buffer)
                return hash.digest()
            }
            var count = 0
            while (source.sampleTime >= 0) {
                assertEquals(source.sampleTime.toDouble(), assembled.sampleTime.toDouble(), 100.0)
                assertArrayEquals(sample(source), sample(assembled))
                source.advance()
                assembled.advance()
                count++
            }
            assertEquals(-1L, assembled.sampleTime)
            return count
        } finally {
            source.release()
            assembled.release()
        }
    }
}
