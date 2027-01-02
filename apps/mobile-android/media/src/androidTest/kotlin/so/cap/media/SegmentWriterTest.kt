package so.cap.media

import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.Collections
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.sin
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SegmentWriterTest {
    private class Event(val timeUs: Long, val frame: Int?, val audible: Boolean = true)

    private class Recording(
        val directory: File,
        val segments: List<Segment>,
        val failures: List<SegmentWriterException>,
        val duration: Double,
    ) {
        fun media(track: SegmentTrack) = segments.filter {
            it.track == track && !it.isInitialization
        }

        fun length(track: SegmentTrack) = media(track).sumOf { it.duration }

        fun fragment(segment: Segment) = Fragment(File(directory, segment.fileName).readBytes())
    }

    private fun directory(name: String): File {
        val arguments = InstrumentationRegistry.getArguments()
        val root =
            arguments.getString("additionalTestOutputDir")?.let(::File)
                ?: InstrumentationRegistry.getInstrumentation().targetContext.cacheDir
        return File(root, name).apply {
            deleteRecursively()
            mkdirs()
        }
    }

    private fun tone(timeUs: Long, audible: Boolean): ByteArray {
        val pcm = ByteArray(BUFFER_FRAMES * AudioEncoder.BYTES_PER_FRAME)
        if (!audible) return pcm
        for (frame in 0 until BUFFER_FRAMES) {
            val seconds = timeUs / 1_000_000.0 + frame.toDouble() / AudioEncoder.SAMPLE_RATE
            val value = (8_000 * sin(2 * PI * 440 * seconds)).toInt()
            pcm[frame * 2] = value.toByte()
            pcm[frame * 2 + 1] = (value shr 8).toByte()
        }
        return pcm
    }

    private fun audioTimes(fromUs: Long, untilUs: Long): List<Long> =
        generateSequence(0L) { it + 1 }
            .map { fromUs + it * BUFFER_FRAMES * 1_000_000 / AudioEncoder.SAMPLE_RATE }
            .takeWhile { it < untilUs }
            .toList()

    private fun record(
        name: String,
        format: VideoFormat,
        audio: Boolean,
        events: List<Event>,
        baseUs: Long,
        stopUs: Long? = null,
        brightFrom: Int = Int.MAX_VALUE,
    ): Recording {
        val directory = directory(name)
        val segments = Collections.synchronizedList(ArrayList<Segment>())
        val failures = Collections.synchronizedList(ArrayList<SegmentWriterException>())
        val writer =
            SegmentWriter(
                SegmentFolder(directory),
                format,
                audio,
                onSegment = { segments += it },
                onFailure = { failures += it },
            )
        val surface = PatternSurface(writer.inputSurface, format.width, format.height)
        for (event in events.sortedBy { it.timeUs }) {
            val frame = event.frame
            if (frame != null) {
                surface.draw(frame, (baseUs + event.timeUs) * 1_000, frame >= brightFrom)
            } else {
                writer.appendAudio(tone(event.timeUs, event.audible), baseUs + event.timeUs)
            }
        }
        val finished = CompletableFuture<Result<Double>>()
        writer.finish(stopUs?.let { baseUs + it }, finished::complete)
        val duration = finished.get(120, TimeUnit.SECONDS).getOrThrow()
        surface.release()
        val recording = Recording(directory, segments.toList(), failures.toList(), duration)
        File(directory, "summary.txt").writeText(summary(writer, recording))
        return recording
    }

    private fun summary(writer: SegmentWriter, recording: Recording): String {
        val lines = ArrayList<String>()
        lines += "video codec=${writer.videoCodecName} audio codec=${writer.audioCodecName}"
        lines += "duration=${recording.duration}"
        for (segment in recording.segments) {
            if (segment.isInitialization) {
                lines += "${segment.fileName} bytes=${segment.bytes}"
                continue
            }
            val samples = recording.fragment(segment).samples
            val keys = samples.withIndex().filter { it.value.sync }.map { it.index }
            val detail = if (segment.track == SegmentTrack.VIDEO) " keyFrames=$keys" else ""
            lines +=
                "${segment.fileName} duration=${segment.duration} samples=${samples.size} bytes=${segment.bytes}$detail"
        }
        return lines.joinToString("\n", postfix = "\n")
    }

    private fun assertOnDisk(recording: Recording) {
        assertTrue(recording.failures.isEmpty())
        for (track in recording.segments.map { it.track }.distinct()) {
            assertEquals(1, recording.segments.count { it.track == track && it.isInitialization })
            val media = recording.media(track)
            assertEquals((1..media.size).toList(), media.map { it.index })
            val scale = if (track == SegmentTrack.VIDEO) 90_000.0 else 48_000.0
            var time = 0L
            for (segment in media) {
                val fragment = recording.fragment(segment)
                assertEquals(segment.index, fragment.sequence)
                assertEquals(time, fragment.baseTime)
                assertTrue(fragment.samples.first().sync)
                assertTrue(fragment.samples.all { it.duration > 0 })
                assertEquals(segment.duration, fragment.samples.sumOf { it.duration } / scale, 1e-9)
                assertTrue(segment.duration <= 10)
                time += fragment.samples.sumOf { it.duration }
            }
        }
        for (segment in recording.segments) {
            assertEquals(segment.bytes, File(recording.directory, segment.fileName).length())
        }
    }

    @Test
    fun tenSecondsOfPatternAndToneBecomeTwoSecondSegments() {
        val frames = (0 until 300).map { Event(it * 1_000_000L / 30, it) }
        val sound = audioTimes(0, 10_000_000).map { Event(it, null, audible = it >= 5_000_000) }
        val recording =
            record(
                "pattern-and-tone",
                VideoFormat(720, 1280, 30, VideoFormat.CAMERA_BITRATE),
                audio = true,
                events = frames + sound,
                baseUs = 5_000_000_000,
                brightFrom = 150,
            )
        assertEquals(10.0, recording.duration, 0.001)
        assertOnDisk(recording)
        assertEquals(
            listOf("video_init.mp4", "audio_init.mp4"),
            recording.segments
                .filter { it.isInitialization }
                .map { it.fileName }
                .sortedDescending(),
        )
        val video = recording.media(SegmentTrack.VIDEO)
        assertEquals(listOf(1, 2, 3, 4, 5), video.map { it.index })
        for (segment in video) {
            assertEquals(2.0, segment.duration, 1.0 / 30)
            assertEquals("video_%06d.m4s".format(segment.index), segment.fileName)
        }
        assertEquals(300, video.sumOf { recording.fragment(it).samples.size })
        val sounds = recording.media(SegmentTrack.AUDIO)
        assertEquals(listOf(1, 2, 3, 4, 5), sounds.map { it.index })
        for (segment in sounds.dropLast(1)) assertEquals(2.0, segment.duration, 1_024.0 / 48_000)
        assertEquals(469, sounds.sumOf { recording.fragment(it).samples.size })
        assertEquals(recording.duration, recording.length(SegmentTrack.AUDIO), 1_024.0 / 48_000)
    }

    @Test
    fun finishDeliversTheTail() {
        val frames = (0 until 165).map { Event(it * 1_000_000L / 30, it) }
        val recording =
            record(
                "tail",
                VideoFormat(320, 568, 30, 500_000),
                audio = false,
                events = frames,
                baseUs = 33_333_333,
            )
        assertEquals(5.5, recording.duration, 0.05)
        assertOnDisk(recording)
        val media = recording.media(SegmentTrack.VIDEO)
        assertTrue(media.size >= 2)
        assertEquals(5.5, recording.length(SegmentTrack.VIDEO), 0.05)
        assertTrue(recording.segments.none { it.track == SegmentTrack.AUDIO })
    }

    @Test
    fun screenRecordingTracksCoverEachOther() {
        val times =
            (0 until 90).map { it * 1_000_000L / 30 } +
                (0 until 48).map { 6_400_000 + it * 1_000_000L / 30 }
        val frames = times.mapIndexed { index, time -> Event(time, index) }
        val sound =
            (audioTimes(800_000, 4_000_000) + audioTimes(5_000_000, 6_500_000)).map {
                Event(it, null)
            }
        val recording =
            record(
                "screen",
                VideoFormat(884, 1918, 30, VideoFormat.screenBitrate(884, 1918)),
                audio = true,
                events = frames + sound,
                baseUs = 5_000_000_000,
                stopUs = 8_400_000,
            )
        assertEquals(8.4, recording.duration, 0.05)
        assertOnDisk(recording)
        assertTrue(abs(recording.length(SegmentTrack.VIDEO) - recording.duration) < 0.1)
        assertTrue(abs(recording.length(SegmentTrack.AUDIO) - recording.duration) < 0.1)
    }

    @Test
    fun aFrameThatGoesBackInTimeKeepsTheTimelineMovingForward() {
        val frames = (0 until 90).map { Event((if (it == 40) 38 else it) * 1_000_000L / 30, it) }
        val directory = directory("backwards")
        val segments = Collections.synchronizedList(ArrayList<Segment>())
        val format = VideoFormat(320, 568, 30, 500_000)
        val writer =
            SegmentWriter(
                SegmentFolder(directory),
                format,
                false,
                onSegment = { segments += it },
                onFailure = {},
            )
        val surface = PatternSurface(writer.inputSurface, format.width, format.height)
        for (event in frames) surface.draw(event.frame!!, (900_000_000 + event.timeUs) * 1_000)
        val finished = CompletableFuture<Result<Double>>()
        writer.finish(null, finished::complete)
        val duration = finished.get(120, TimeUnit.SECONDS).getOrThrow()
        val recording = Recording(directory, segments.toList(), emptyList(), duration)
        surface.release()
        File(directory, "summary.txt").writeText(summary(writer, recording))
        assertEquals(3.0, recording.duration, 0.05)
        assertOnDisk(recording)
        assertEquals(recording.duration, recording.length(SegmentTrack.VIDEO), 0.001)
    }

    @Test
    fun withheldEndOfInputKeepsWhatDrainedBeforeTheDeadline() {
        val directory = directory("withheld-end-of-input")
        val segments = Collections.synchronizedList(ArrayList<Segment>())
        val format = VideoFormat(320, 568, 30, 500_000)
        val writer =
            SegmentWriter(
                SegmentFolder(directory),
                format,
                false,
                onSegment = { segments += it },
                onFailure = {},
                videoEndOfInput = VideoEndOfInput.WITHHOLD,
            )
        val surface = PatternSurface(writer.inputSurface, format.width, format.height)
        for (frame in 0 until 90) surface.draw(frame, (frame + 1) * 1_000_000_000L / 30)
        val finished = CompletableFuture<Result<Double>>()
        writer.finish(null, finished::complete)

        val failure =
            checkNotNull(
                finished.get(120, TimeUnit.SECONDS).exceptionOrNull() as? SegmentWriterException
            )
        surface.release()

        assertEquals(SegmentWriterException.Reason.UNFINISHED, failure.reason)
        assertTrue(failure.keptSeconds > 1.0)
        val recording = Recording(directory, segments.toList(), emptyList(), failure.keptSeconds)
        assertEquals(failure.keptSeconds, recording.length(SegmentTrack.VIDEO), 0.1)
    }

    @Test
    fun finishBeforeAnyFrameReportsNothingRecorded() {
        val segments = Collections.synchronizedList(ArrayList<Segment>())
        val writer =
            SegmentWriter(
                SegmentFolder(directory("empty")),
                VideoFormat(320, 568, 30, 500_000),
                audio = true,
                onSegment = { segments += it },
                onFailure = {},
            )
        val finished = CompletableFuture<Result<Double>>()
        writer.finish(null, finished::complete)
        assertEquals(0.0, finished.get(120, TimeUnit.SECONDS).getOrThrow(), 0.0)
        assertTrue(segments.none { !it.isInitialization })
    }

    private fun reasonAfterTheDirectoryGoes(name: String, framesAfter: Int): List<Any?> {
        val directory = directory(name)
        val format = VideoFormat(320, 568, 30, 500_000)
        val initialised = CompletableFuture<Unit>()
        val failed = CompletableFuture<SegmentWriterException>()
        val writer =
            SegmentWriter(
                SegmentFolder(directory),
                format,
                false,
                onSegment = { if (it.isInitialization) initialised.complete(Unit) },
                onFailure = failed::complete,
            )
        val surface = PatternSurface(writer.inputSurface, format.width, format.height)
        val draw = { frame: Int -> surface.draw(frame, (frame + 1) * 1_000_000_000L / 30) }
        (0 until 30).forEach(draw)
        initialised.get(120, TimeUnit.SECONDS)
        directory.deleteRecursively()
        (30 until 30 + framesAfter).forEach(draw)
        val reported = if (framesAfter > 0) failed.get(120, TimeUnit.SECONDS).reason else null
        val finished = CompletableFuture<Result<Double>>()
        writer.finish(null, finished::complete)
        val failure = finished.get(120, TimeUnit.SECONDS).exceptionOrNull()
        surface.release()
        return listOf(reported, (failure as SegmentWriterException).reason)
    }

    @Test
    fun aSegmentThatCannotBeWrittenAtFinishFailsWithThatReason() {
        assertEquals(
            listOf(null, SegmentWriterException.Reason.WRITE_FAILED),
            reasonAfterTheDirectoryGoes("write-failure-at-finish", 0),
        )
    }

    @Test
    fun aSegmentThatCouldNotBeWrittenEarlierFailsFinishWithThatReason() {
        assertEquals(
            listOf(
                SegmentWriterException.Reason.WRITE_FAILED,
                SegmentWriterException.Reason.WRITE_FAILED,
            ),
            reasonAfterTheDirectoryGoes("write-failure-before-finish", 75),
        )
    }

    private companion object {
        const val BUFFER_FRAMES = 1_024
    }
}
