package so.cap.media

import android.graphics.Color
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMetadataRetriever
import android.view.Surface
import java.io.File
import java.io.OutputStream
import java.util.Collections
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.PI
import kotlin.math.sin
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RecordingPipelineTest {
    private val format = VideoFormat(320, 568, 30, 1_000_000)
    private val renderer = GlFrameRenderer()
    private val readers = FrameReaders()
    private val segments = Collections.synchronizedList(ArrayList<Segment>())
    private val failures = Collections.synchronizedList(ArrayList<SegmentWriterException>())
    private val origin = CompletableFuture<Long>()
    private var painter: SensorPainter? = null

    @After
    fun tearDown() {
        painter?.release()
        renderer.release()
        readers.close()
    }

    private fun writer(sink: SegmentSink, audio: Boolean = false) =
        SegmentWriter(
            sink,
            format,
            audio,
            onSegment = { segments += it },
            onFailure = { failures += it },
            onStart = origin::complete,
        )

    private fun screen(): SensorPainter {
        val surface = CompletableFuture<Surface>()
        renderer.attachCamera(
            FrameSource(format.width, format.height, 0, false, true),
            surface::complete,
        )
        return SensorPainter(surface.get(WAIT, TimeUnit.SECONDS)).also { painter = it }
    }

    private fun SensorPainter.fill(colour: Int, timeNs: Long) = grid(1, 1, listOf(colour), timeNs)

    private fun finish(writer: SegmentWriter, stopUs: Long?): Double {
        val finished = CompletableFuture<Result<Double>>()
        renderer.stopEncoding { writer.finish(stopUs, finished::complete) }
        return finished.get(WAIT, TimeUnit.SECONDS).getOrThrow()
    }

    private fun colours(directory: File): List<Int> {
        val video = RecordedTrack(directory, segments.filter { it.track == SegmentTrack.VIDEO })
        return decodedFrames(video.joined("video.mp4")) { it.colour(0.5f, 0.5f) }.map { it.second }
    }

    @Test
    fun aRecordingBeginsAtZeroWithoutTheCountdownInIt() {
        val directory = outputDirectory("begins-at-zero")
        val writer = writer(SegmentFolder(directory))
        renderer.encodeInto(writer, format.width, format.height)
        val shown = readers.reader(108, 192)
        renderer.setViewfinder(shown.surface)
        val screen = screen()
        val zero = CaptureClock.nowNs() + 60_000_000_000
        screen.fill(Color.RED, zero - 1_000_000_000)
        shown.next()
        renderer.begin(zero, settleNs = 50_000_000)
        screen.fill(Color.YELLOW, zero + 20_000_000)
        shown.next()
        screen.fill(Color.GREEN, zero + 66_000_000)
        shown.next()
        for (frame in 3..30) {
            screen.fill(Color.BLUE, zero + frame * 33_333_333L)
            shown.next()
        }
        val duration = finish(writer, zero / 1_000 + 1_100_000)

        assertEquals(zero / 1_000, origin.get(WAIT, TimeUnit.SECONDS))
        assertEquals(1.1, duration, 0.04)
        assertTrue(failures.isEmpty())
        val seen = colours(directory)
        assertEquals(name(Color.GREEN), name(seen.first()))
        assertEquals(setOf(name(Color.GREEN), name(Color.BLUE)), seen.map(::name).toSet())
    }

    @Test
    fun aStillScreenAlsoBeginsAtZero() {
        val directory = outputDirectory("begins-still")
        val writer = writer(SegmentFolder(directory))
        renderer.encodeInto(writer, format.width, format.height)
        val shown = readers.reader(108, 192)
        renderer.setViewfinder(shown.surface)
        screen().fill(Color.RED, CaptureClock.nowNs())
        shown.next()
        val zero = CaptureClock.nowNs()
        renderer.begin(zero)

        assertEquals(zero / 1_000, origin.get(WAIT, TimeUnit.SECONDS))
        finish(writer, CaptureClock.nowUs())
        assertEquals(name(Color.RED), name(colours(directory).first()))
    }

    @Test
    fun soundAndPictureStayTogetherAcrossAStillScreen() {
        val directory = outputDirectory("still-screen")
        val stillFor = CountDownLatch(3)
        val writer =
            SegmentWriter(
                SegmentFolder(directory),
                format,
                audio = true,
                onSegment = {
                    segments += it
                    if (it.track == SegmentTrack.VIDEO) stillFor.countDown()
                },
                onFailure = { failures += it },
                onStart = origin::complete,
            )
        renderer.encodeInto(writer, format.width, format.height, held = false)
        val shown = readers.reader(108, 192)
        renderer.setViewfinder(shown.surface)
        val surface = CompletableFuture<Surface>()
        renderer.attachScreen(format.width, format.height, format.fps, surface::complete)
        val screen = SensorPainter(surface.get(WAIT, TimeUnit.SECONDS)).also { painter = it }
        screen.fill(Color.RED, System.nanoTime())
        shown.next()
        val startUs = origin.get(WAIT, TimeUnit.SECONDS)
        val changed = AtomicLong(Long.MAX_VALUE)
        val heard = CountDownLatch(50)
        var nextUs = startUs
        val microphone = Executors.newSingleThreadScheduledExecutor()
        microphone.scheduleAtFixedRate(
            {
                while (nextUs + TONE_US <= CaptureClock.nowUs()) {
                    val sounding = nextUs >= changed.get()
                    writer.appendAudio(if (sounding) tone() else ByteArray(640), nextUs)
                    if (sounding) heard.countDown()
                    nextUs += TONE_US
                }
            },
            0,
            20,
            TimeUnit.MILLISECONDS,
        )
        assertTrue(stillFor.await(WAIT, TimeUnit.SECONDS))
        val changedUs = CaptureClock.nowUs()
        changed.set(changedUs)
        screen.fill(Color.GREEN, System.nanoTime())
        shown.next()
        assertTrue(heard.await(WAIT, TimeUnit.SECONDS))
        microphone.shutdown()
        assertTrue(microphone.awaitTermination(WAIT, TimeUnit.SECONDS))
        val stopUs = nextUs
        val duration = finish(writer, stopUs)

        assertTrue(failures.joinToString { it.reason.name }, failures.isEmpty())
        assertEquals((stopUs - startUs) / 1_000_000.0, duration, 0.05)
        val moment = (changedUs - startUs) / 1_000_000.0
        val video = RecordedTrack(directory, segments.filter { it.track == SegmentTrack.VIDEO })
        val pictures = decodedFrames(video.joined("video.mp4")) { name(it.colour(0.5f, 0.5f)) }
        val seen = pictures.first { it.second == name(Color.GREEN) }.first
        assertEquals(moment, seen / 1_000_000.0, 0.05)
        assertTrue(pictures.all { (at, colour) -> (at < seen) == (colour == name(Color.RED)) })
        val audio = RecordedTrack(directory, segments.filter { it.track == SegmentTrack.AUDIO })
        val sound = decodedSound(audio.joined("audio.mp4"))
        val onset = sound.indexOfFirst { it > 2_000 } / AudioEncoder.SAMPLE_RATE.toDouble()
        assertEquals(moment, onset, 0.05)
        assertEquals(duration, sound.size / AudioEncoder.SAMPLE_RATE.toDouble(), 0.05)
    }

    @Test
    fun aLostEncoderIsReplacedAndTheRecordingGoesOn() {
        val directory = outputDirectory("lost-encoder")
        val writer = writer(SegmentFolder(directory))
        val shown = readers.reader(108, 192)
        renderer.setViewfinder(shown.surface)
        renderer.encodeInto(writer, format.width, format.height, held = false)
        val screen = screen()
        val first = writer.inputSurface
        repeat(30) {
            screen.fill(Color.RED, CaptureClock.nowNs())
            shown.next()
        }
        origin.get(WAIT, TimeUnit.SECONDS)
        writer.surfaceFailed(first)
        repeat(60) {
            screen.fill(Color.BLUE, CaptureClock.nowNs())
            shown.next()
        }
        val stopUs = CaptureClock.nowUs()
        val duration = finish(writer, stopUs)

        assertTrue(writer.inputSurface !== first)
        assertTrue(failures.joinToString { it.reason.name }, failures.isEmpty())
        assertEquals((stopUs - origin.get()) / 1_000_000.0, duration, 0.1)
        val seen = colours(directory).map(::name)
        assertEquals(name(Color.RED), seen.first())
        assertEquals(name(Color.BLUE), seen.last())
        RecordedTrack(directory, segments.toList()).assertWellFormed(90_000.0)
    }

    @Test
    fun stalledStorageHoldsUpNothingButTheUpload() {
        val directory = outputDirectory("stalled-storage")
        val stall = CountDownLatch(1)
        val folder = SegmentFolder(directory)
        val writer =
            writer(
                object : SegmentSink by folder {
                    override fun write(segment: Segment, content: (OutputStream) -> Unit) {
                        stall.await(WAIT, TimeUnit.SECONDS)
                        folder.write(segment, content)
                    }
                }
            )
        val surface = PatternSurface(writer.inputSurface, format.width, format.height)
        val base = CaptureClock.nowNs()
        for (frame in 0 until 180) surface.draw(frame, base + frame * 33_333_333L)
        val finished = CompletableFuture<Result<Double>>()
        writer.finish(null, finished::complete)
        origin.get(WAIT, TimeUnit.SECONDS)
        assertTrue(segments.isEmpty())
        stall.countDown()
        assertEquals(6.0, finished.get(WAIT, TimeUnit.SECONDS).getOrThrow(), 0.05)
        surface.release()
        RecordedTrack(directory, segments.toList()).assertWellFormed(90_000.0)
    }

    @Test
    fun aStudioFilePlaysAndSoDoesOneThatWasCutOff() {
        val file = File(outputDirectory("studio-file"), "screen.mp4")
        val writer = writer(TrackFileSink(file), audio = true)
        val surface = PatternSurface(writer.inputSurface, format.width, format.height)
        val base = 1_000_000_000L
        for (frame in 0 until 150) {
            surface.draw(frame, base + frame * 33_333_333L)
            repeat(5) { writer.appendAudio(tone(), base / 1_000 + (frame * 5 + it) * 6_667L) }
        }
        val finished = CompletableFuture<Result<Double>>()
        writer.finish(null, finished::complete)
        val duration = finished.get(WAIT, TimeUnit.SECONDS).getOrThrow()
        surface.release()
        val cutOff = File(file.parentFile, "cut-off.mp4")
        cutOff.writeBytes(file.readBytes().copyOf((file.length() / 2).toInt()))

        val whole = TrackFile.finish(file)
        assertEquals(5.0, duration, 0.05)
        assertEquals(duration, whole.videoSeconds, 0.001)
        assertEquals(duration, checkNotNull(whole.audioSeconds), 0.05)
        assertPlays(file, duration)

        val kept = TrackFile.finish(cutOff).videoSeconds
        assertTrue("kept $kept", kept in 1.9..4.1)
        assertPlays(cutOff, kept)
    }

    private fun tone(): ByteArray {
        val pcm = ByteArray(640)
        for (frame in 0 until 320) {
            val value = (8_000 * sin(2 * PI * frame / 48)).toInt()
            pcm[frame * 2] = value.toByte()
            pcm[frame * 2 + 1] = (value shr 8).toByte()
        }
        return pcm
    }

    private fun assertPlays(file: File, seconds: Double) {
        val extractor = MediaExtractor()
        extractor.setDataSource(file.path)
        val tracks = (0 until extractor.trackCount).map(extractor::getTrackFormat)
        extractor.release()
        assertEquals(
            setOf(MediaFormat.MIMETYPE_VIDEO_AVC, MediaFormat.MIMETYPE_AUDIO_AAC),
            tracks.map { it.getString(MediaFormat.KEY_MIME) }.toSet(),
        )
        val video = tracks.single {
            it.getString(MediaFormat.KEY_MIME) == MediaFormat.MIMETYPE_VIDEO_AVC
        }
        assertEquals(seconds, video.getLong(MediaFormat.KEY_DURATION) / 1_000_000.0, 0.05)
        val retriever = MediaMetadataRetriever()
        retriever.setDataSource(file.path)
        for (at in listOf(0.0, seconds / 2, seconds - 0.05)) {
            assertNotNull(
                retriever.getFrameAtTime(
                    (at * 1_000_000).toLong(),
                    MediaMetadataRetriever.OPTION_CLOSEST,
                )
            )
        }
        retriever.release()
    }

    private companion object {
        const val WAIT = 60L
        const val TONE_US = 6_667L
    }
}
