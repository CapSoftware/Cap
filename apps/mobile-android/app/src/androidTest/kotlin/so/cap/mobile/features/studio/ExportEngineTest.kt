package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.graphics.Color
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMetadataRetriever
import androidx.core.graphics.createBitmap
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.EditRange
import so.cap.kit.HiddenArea
import so.cap.kit.HideBox
import so.cap.kit.HideKey
import so.cap.kit.HideStyle
import so.cap.kit.Rgb
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.ZoomSegment
import so.cap.mobile.CapApplication
import so.cap.mobile.FreshAppState
import so.cap.mobile.pictureVideo
import so.cap.mobile.recordedVideo
import so.cap.mobile.withTone

/** Exports of a recording whose colour says which half second it is. */
@RunWith(AndroidJUnit4::class)
class ExportEngineTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val colours =
        listOf(
            Color.RED,
            Color.GREEN,
            Color.BLUE,
            Color.YELLOW,
            Color.MAGENTA,
            Color.CYAN,
            Color.WHITE,
            Color.DKGRAY,
        )
    private val stretches =
        (0 until SECONDS * 2).map { half ->
            createBitmap(360, 800).apply { eraseColor(colours[half % colours.size]) } to 500L
        }
    private lateinit var recording: File

    @Before
    fun record() {
        recording = recordedVideo(app, "halves", 360, 800, stretches)
    }

    @Test
    fun anUneditedRecordingIsCopiedSampleForSample() {
        val out = export(project(), "copied")

        assertEquals(samples(recording, "video/"), samples(out, "video/"))
        assertEquals(samples(recording, "audio/"), samples(out, "audio/"))
        assertMoments(out, listOf(EditRange(0.0, SECONDS.toDouble())))
        val start = out.readBytes().toString(Charsets.ISO_8859_1)
        assertTrue("moov" in start.substringBefore("mdat"))
    }

    @Test fun aTrimKeepsTheRecordingsOwnSamplesAndShowsTheRightMoments() = assertTrimIsCopied()

    @Test
    fun aTrimOfAnOlderRecordingKeepsItsSamplesToo() {
        recording =
            withTone(
                app,
                pictureVideo(app, "older", 360, 800, stretches, asRecorded = true),
                SECONDS.toDouble(),
            )

        assertTrimIsCopied()
    }

    private fun assertTrimIsCopied() {
        val clips = listOf(EditRange(0.7, 3.2), EditRange(5.1, 7.9))
        val out = export(project(clips), "trimmed")

        assertEquals(5.3, seconds(out, "video/"), 0.001)
        assertEquals(5.3, seconds(out, "audio/"), ENCODER_DELAY)
        assertMoments(out, clips)
        val recorded = samples(recording, "video/").map { it.second }.toSet()
        val kept = samples(out, "video/").count { it.second in recorded }
        assertTrue("$kept samples kept", kept >= 60)
    }

    @Test
    fun onlyWhatAZoomOrSomethingHiddenChangesIsDrawn() {
        val box = HideBox(0.1, 0.1, 0.3, 0.1)
        val hidden =
            HiddenArea("name", 5.2, 5.7, listOf(HideKey(5.2, box)), HideStyle.SOLID, Rgb(0, 0, 0))
        val plain = project()
        val edits =
            listOf(
                plain.copy(zoomSegments = listOf(ZoomSegment(1.1, 1.9))) to 1.1..2.0,
                plain.copy(hidden = listOf(hidden)) to 5.2..6.0,
            )
        val recorded = samples(recording, "video/")
        for ((edit, changed) in edits) {
            val out = export(edit, "parts")

            assertEquals(SECONDS.toDouble(), seconds(out, "video/"), 0.001)
            assertMoments(out, edit.clips)
            val made = samples(out, "video/")
            assertEquals(recorded.map { it.first }, made.map { it.first })
            assertEquals(
                recorded.filter { it.first / 1e6 !in changed.start - 0.01..changed.endInclusive },
                made.filter { it.first / 1e6 !in changed.start - 0.01..changed.endInclusive },
            )
        }
        val out = File(app.cacheDir, "parts.mp4")
        for ((time, covered) in listOf(5.1 to false, 5.21 to true, 5.4 to true, 5.75 to false)) {
            val frame = frame(out, time)
            val inside = frame.getPixel(frame.width / 4, frame.height * 3 / 20)
            assertEquals("$time", covered, away(Color.BLACK, inside) < 40)
        }
    }

    @Test
    fun aDrawnTrimShowsTheSameMomentsAsACopiedOne() {
        val clips = listOf(EditRange(0.7, 3.2), EditRange(5.1, 7.9))
        val drawn = export(project(clips, padding = 4.0), "drawn")

        assertEquals(5.3, seconds(drawn, "video/"), 0.001)
        assertMoments(drawn, clips)
    }

    @Test
    fun clipsInAnotherOrderPlayInThatOrderWithTheirSound() {
        val clips = listOf(EditRange(4.6, 6.9), EditRange(0.2, 2.1), EditRange(2.7, 3.9))
        for (padding in listOf(0.0, 4.0)) {
            val out = export(project(clips, padding), "order")

            assertEquals(5.4, seconds(out, "video/"), 0.001)
            assertMoments(out, clips)
            val sound = decode(out)
            for (from in listOf(0.3, 2.6, 4.4)) {
                assertEquals(440.0, pitch(sound, from, from + 0.8), 6.0)
            }
        }
    }

    @Test
    fun aVideoThatEndsOnAStillScreenKeepsItsWholeLength() {
        recording = recordedVideo(app, "still", 360, 800, stretches.take(4), stillMillis = 1_500)
        val whole = listOf(EditRange(0.0, 3.5))
        val edits =
            mapOf(
                "copied" to project(whole, length = 3.5),
                "trimmed" to project(listOf(EditRange(0.7, 2.9)), length = 3.5),
                "inside" to project(listOf(EditRange(2.4, 3.2)), length = 3.5),
                "drawn" to project(whole, padding = 4.0, length = 3.5),
            )
        for ((name, edit) in edits) {
            val out = export(edit, "still-$name")

            assertEquals(name, edit.timeline.outputDuration, seconds(out, "video/"), 0.001)
            assertEquals(name, edit.timeline.outputDuration, seconds(out, "audio/"), ENCODER_DELAY)
        }
    }

    @Test
    fun clipSpeedChangesTheLengthButNotThePitch() {
        val clips = listOf(EditRange(0.0, 4.0, 2.0), EditRange(4.0, 5.0, 0.5))
        val out = export(project(clips), "speeds")

        assertEquals(4.0, seconds(out, "video/"), 0.001)
        assertEquals(4.0, seconds(out, "audio/"), ENCODER_DELAY)
        assertMoments(out, clips)
        val sound = decode(out)
        assertEquals(440.0, pitch(sound, 0.3, 1.7), 6.0)
        assertEquals(440.0, pitch(sound, 2.3, 3.7), 6.0)
    }

    @Test
    fun soundStaysWholeOverACutThatLeavesNothingOut() {
        val out = export(project(listOf(EditRange(0.0, 2.0), EditRange(2.0, 4.0))), "joined")
        val sound = decode(out)

        assertEquals(440.0, pitch(sound, 1.9, 2.1), 6.0)
        val joint = (1.98 * RATE).toInt() until (2.02 * RATE).toInt()
        val steepest = joint.maxOf { abs(sound[it + 1] - sound[it]) }
        assertTrue("$steepest", steepest < 2 * 8_000 * 2 * Math.PI * 440 / RATE)
    }

    @Test
    fun theSameExportIsNotMadeTwice() {
        val project = project(listOf(EditRange(0.0, 2.0)))
        val first = export(project, "again")
        val made = first.lastModified()
        val node = android.system.Os.stat(first.path).st_ino

        export(project.copy(title = "Renamed"), "again")
        assertEquals(node, android.system.Os.stat(first.path).st_ino)
        assertEquals(made, first.lastModified())

        export(project(listOf(EditRange(0.0, 1.0))), "again")
        assertEquals(1.0, seconds(first, "video/"), 0.001)
    }

    @Test
    fun aTrimSoundsExactlyAsTheRecordingDid() {
        val out = export(project(listOf(EditRange(1.234, 6.5))), "ends")

        val recorded = samples(recording, "audio/").map { it.second }.toSet()
        assertTrue(samples(out, "audio/").all { it.second in recorded })
        val before = heard(recording)
        val after = heard(out)
        val start = (1.234 * RATE).roundToInt()
        for (frame in 0 until (5.266 * RATE).roundToInt()) {
            assertEquals("$frame", before[start + frame], after[frame])
        }
    }

    @Test
    fun onlyTheSoundAroundACutIsCompressedAgainAndNoCutClicks() {
        val clips =
            listOf(
                EditRange(0.0, 1.301),
                EditRange(1.602, 2.803),
                EditRange(3.104, 4.0, 2.0),
                EditRange(4.305, 5.506),
                EditRange(6.007, 7.9),
            )
        val timeline = project(clips).timeline
        val out = export(project(clips), "cuts")

        assertEquals(timeline.outputDuration, seconds(out, "audio/"), ENCODER_DELAY)
        val recorded = samples(recording, "audio/").map { it.second }.toSet()
        val packets = samples(out, "audio/")
        assertEquals(
            packets.indices.toList(),
            packets.map { ((it.first - packets[0].first) / 21_333.3).roundToInt() },
        )
        val made = packets.count { it.second !in recorded }
        assertTrue("$made of ${packets.size} made", made in 1..40)
        val sound = heard(out)
        val steepest = 2 * 8_000 * 2 * Math.PI * 440 / RATE
        for (cut in timeline.outputStarts.drop(1)) {
            val at = (cut * RATE).roundToInt()
            for (frame in at - RATE / 10 until at + RATE / 10) {
                val step = abs(sound[frame + 1] - sound[frame])
                assertTrue("$step at $frame, cut at $at", step < steepest)
            }
            assertTrue((at - 40..at + 40).maxOf { abs(sound[it].toInt()) } < 3_000)
            assertEquals(440.0, pitch(sound, cut - 0.2, cut - 0.01), 12.0)
            assertEquals(440.0, pitch(sound, cut + 0.01, cut + 0.2), 12.0)
        }
    }

    @Test
    fun soundThatStartsBeforeItsVideoIsCopiedFromItsFirstPacket() {
        val early = export(project(listOf(EditRange(1.234, 7.9))), "early")
        assertTrue(samples(early, "audio/").first().first < 0)

        val clips = listOf(EditRange(0.0, 2.503), EditRange(3.507, 6.6))
        val out = export(project(clips, length = 6.666), "early-cut", early)

        val before = heard(early)
        val after = heard(out)
        for (frame in 0 until (2.4 * RATE).roundToInt()) {
            assertEquals("$frame", before[frame], after[frame])
        }
        assertEquals(5.596, seconds(out, "audio/"), ENCODER_DELAY)
        assertEquals(440.0, pitch(after, 3.0, 5.4), 12.0)
    }

    private fun assertMoments(out: File, clips: List<EditRange>) {
        MediaMetadataRetriever().use { reader ->
            reader.setDataSource(out.path)
            var start = 0.0
            for (clip in clips) {
                var at = 0.05
                while (at < clip.outputDuration - 0.05) {
                    val source = clip.start + at * clip.speed
                    val intoHalf = source * 2 % 1
                    if (intoHalf in 0.2..0.8) {
                        val expected = colours[(source * 2).toInt() % colours.size]
                        val frame =
                            checkNotNull(
                                reader.getFrameAtTime(
                                    ((start + at) * 1_000_000).toLong(),
                                    MediaMetadataRetriever.OPTION_CLOSEST,
                                )
                            )
                        assertNear("${start + at} shows $source", expected, frame)
                    }
                    at += 0.11
                }
                start += clip.outputDuration
            }
        }
    }

    private fun assertNear(message: String, expected: Int, frame: Bitmap) {
        val actual = frame.getPixel(frame.width / 2, frame.height / 2)
        assertTrue("$message: ${Integer.toHexString(actual)}", away(expected, actual) < 40)
    }

    private fun away(expected: Int, actual: Int): Int =
        maxOf(
            abs(Color.red(expected) - Color.red(actual)),
            abs(Color.green(expected) - Color.green(actual)),
            abs(Color.blue(expected) - Color.blue(actual)),
        )

    private fun frame(file: File, seconds: Double): Bitmap =
        MediaMetadataRetriever().use { reader ->
            reader.setDataSource(file.path)
            checkNotNull(
                reader.getFrameAtTime(
                    (seconds * 1_000_000).toLong(),
                    MediaMetadataRetriever.OPTION_CLOSEST,
                )
            )
        }

    private fun project(
        clips: List<EditRange> = listOf(EditRange(0.0, SECONDS.toDouble())),
        padding: Double = 0.0,
        length: Double = SECONDS.toDouble(),
    ) =
        StudioProject(
            id = "engine",
            title = "Engine",
            createdAt = 0,
            recording = StudioRecording(length, StudioTrack(360, 800)),
            clips = clips,
            background = BackgroundConfiguration(padding = padding, rounding = 0.0),
        )

    private fun export(
        project: StudioProject,
        name: String,
        recording: File = this.recording,
    ): File {
        val out = File(app.cacheDir, "$name.mp4")
        val result = CompletableDeferred<StudioExportResult>()
        val scope = MainScope()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            startStudioExport(
                app,
                project,
                recording,
                null,
                ExportQuality.FULL_HD,
                motionBlur = false,
                captions = null,
                out,
                scope,
                onProgress = {},
                onFinished = { result.complete(it) },
            )
        }
        assertEquals(StudioExportResult.Done(out), runBlocking { result.await() })
        scope.cancel()
        return out
    }

    private fun <T> open(file: File, kind: String, block: (MediaExtractor, MediaFormat) -> T): T {
        val extractor = MediaExtractor()
        try {
            extractor.setDataSource(file.path)
            val track =
                (0 until extractor.trackCount).first {
                    extractor
                        .getTrackFormat(it)
                        .getString(MediaFormat.KEY_MIME)
                        .orEmpty()
                        .startsWith(kind)
                }
            extractor.selectTrack(track)
            return block(extractor, extractor.getTrackFormat(track))
        } finally {
            extractor.release()
        }
    }

    private fun samples(file: File, kind: String): List<Pair<Long, Int>> =
        open(file, kind) { extractor, _ ->
            val buffer = ByteBuffer.allocate(1 shl 20)
            generateSequence {
                if (extractor.sampleTrackIndex < 0) null
                else {
                    buffer.clear()
                    buffer.limit(extractor.readSampleData(buffer, 0))
                    val sample = extractor.sampleTime to buffer.hashCode()
                    extractor.advance()
                    sample
                }
            }
                .toList()
        }

    private fun seconds(file: File, kind: String): Double =
        open(file, kind) { _, format -> format.getLong(MediaFormat.KEY_DURATION) / 1_000_000.0 }

    /**
     * What a player lets out, which skips what lies before the start. Most decoders have already
     * left that out.
     */
    private fun heard(file: File): ShortArray {
        val sound = decode(file)
        if (sound.size < samples(file, "audio/").size * 1_024) return sound
        val startUs = open(file, "audio/") { extractor, _ -> extractor.sampleTime }
        return sound.copyOfRange((-startUs * RATE / 1e6).roundToInt().coerceAtLeast(0), sound.size)
    }

    private fun decode(file: File): ShortArray =
        open(file, "audio/") { extractor, format ->
            val codec =
                MediaCodec.createDecoderByType(checkNotNull(format.getString(MediaFormat.KEY_MIME)))
            codec.configure(format, null, null, 0)
            codec.start()
            val sound = ArrayList<Short>()
            val info = MediaCodec.BufferInfo()
            var fed = false
            while (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM == 0) {
                val input = if (fed) -1 else codec.dequeueInputBuffer(0)
                if (input >= 0) {
                    val size =
                        extractor.readSampleData(checkNotNull(codec.getInputBuffer(input)), 0)
                    fed = size < 0
                    codec.queueInputBuffer(
                        input,
                        0,
                        size.coerceAtLeast(0),
                        extractor.sampleTime.coerceAtLeast(0),
                        if (fed) MediaCodec.BUFFER_FLAG_END_OF_STREAM else 0,
                    )
                    extractor.advance()
                }
                val output = codec.dequeueOutputBuffer(info, 5_000)
                if (output >= 0) {
                    val data = checkNotNull(codec.getOutputBuffer(output))
                    data.position(info.offset).limit(info.offset + info.size)
                    val shorts = data.order(ByteOrder.nativeOrder()).asShortBuffer()
                    val channels = codec.outputFormat.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
                    while (shorts.remaining() >= channels) {
                        sound += shorts.get()
                        repeat(channels - 1) { shorts.get() }
                    }
                    codec.releaseOutputBuffer(output, false)
                }
            }
            codec.release()
            sound.toShortArray()
        }

    /** The tone between two moments, from how often it rises through zero. */
    private fun pitch(sound: ShortArray, from: Double, to: Double): Double {
        val range = (from * RATE).toInt() until (to * RATE).toInt()
        val rises = range.count { sound[it] < 0 && sound[it + 1] >= 0 }
        return rises / (to - from)
    }

    private companion object {
        const val SECONDS = 8
        const val RATE = 48_000

        /** An extractor counts the silence an AAC encoder starts with; players skip it. */
        const val ENCODER_DELAY = 0.05
    }
}
