package so.cap.media

import android.graphics.Color
import android.view.Surface
import java.util.Collections
import java.util.concurrent.CompletableFuture
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class GlFrameRendererTest {
    private val renderer = GlFrameRenderer()
    private val readers = FrameReaders()
    private val encoderFailures = LinkedBlockingQueue<Unit>()
    private var painter: SensorPainter? = null
    private var nextTimeNs = CaptureClock.nowNs() + AHEAD_NS

    @After
    fun tearDown() {
        painter?.release()
        renderer.release()
        readers.close()
    }

    private fun camera(
        sensorOrientation: Int,
        front: Boolean,
        width: Int = 1920,
        height: Int = 1080,
        realtime: Boolean = true,
    ): SensorPainter {
        painter?.release()
        val surface = CompletableFuture<Surface>()
        renderer.attachCamera(
            FrameSource(width, height, sensorOrientation, front, realtime),
            surface::complete,
        )
        return SensorPainter(surface.get(WAIT_SECONDS, TimeUnit.SECONDS)).also { painter = it }
    }

    private fun encodeTo(surface: Surface, width: Int, height: Int) {
        renderer.startEncoding(surface, width, height) { encoderFailures.put(Unit) }
    }

    private fun stopEncoding() {
        val stopped = CompletableFuture<Unit>()
        renderer.stopEncoding { stopped.complete(Unit) }
        stopped.get(WAIT_SECONDS, TimeUnit.SECONDS)
    }

    private fun time(): Long {
        nextTimeNs += FRAME_NS
        return nextTimeNs
    }

    private fun sensorQuadrants(turn: Int): List<Int> {
        val (topLeft, topRight, bottomLeft, bottomRight) = UPRIGHT
        return when (turn) {
            90 -> listOf(topRight, bottomRight, topLeft, bottomLeft)
            180 -> listOf(bottomRight, bottomLeft, topRight, topLeft)
            270 -> listOf(bottomLeft, topLeft, bottomRight, topRight)
            else -> UPRIGHT
        }
    }

    @Test
    fun everySensorOrientationAndFacingIsEncodedUprightAndUnmirrored() {
        val encoder = readers.reader(1080, 1920)
        encodeTo(encoder.surface, 1080, 1920)
        for (front in listOf(false, true)) {
            for (orientation in listOf(0, 90, 180, 270)) {
                val time = time()
                camera(orientation, front).grid(2, 2, sensorQuadrants(orientation), time)
                encoder.at(time).assertGrid("sensor at $orientation, front $front", 2, 2, UPRIGHT)
            }
        }
    }

    @Test
    fun theViewfinderFillsItsOwnShapeAndMirrorsOnlyTheFrontCamera() {
        val viewfinder = readers.reader(720, 720)
        renderer.setViewfinder(viewfinder.surface)
        val mirrored = listOf(UPRIGHT[1], UPRIGHT[0], UPRIGHT[3], UPRIGHT[2])
        for (orientation in listOf(0, 90, 180, 270)) {
            camera(orientation, front = false).grid(2, 2, sensorQuadrants(orientation), time())
            viewfinder.next().assertGrid("back sensor at $orientation", 2, 2, UPRIGHT)
            camera(orientation, front = true).grid(2, 2, sensorQuadrants(orientation), time())
            viewfinder.next().assertGrid("front sensor at $orientation", 2, 2, mirrored)
        }
    }

    @Test
    fun aFourByThreeSensorIsCroppedToItsSixMiddleBands() {
        val encoder = readers.reader(1080, 1920)
        encodeTo(encoder.surface, 1080, 1920)
        val time = time()
        camera(90, front = false, width = 1440, height = 1080).grid(1, 8, PALETTE.reversed(), time)
        encoder.at(time).assertGrid("six of eight bands", 6, 1, PALETTE.subList(1, 7))
    }

    @Test
    fun aSquareSensorIsCroppedToItsEighteenMiddleColumns() {
        val encoder = readers.reader(1080, 1920)
        encodeTo(encoder.surface, 1080, 1920)
        val columns = List(32) { PALETTE[it % PALETTE.size] }
        val time = time()
        camera(0, front = true, width = 1080, height = 1080).grid(32, 1, columns, time)
        encoder.at(time).assertGrid("eighteen of 32 columns", 18, 1, columns.subList(7, 25))
    }

    @Test
    fun aTurnedDisplayGetsAnUprightLandscapeFrame() {
        val encoder = readers.reader(1920, 1080)
        encodeTo(encoder.surface, 1920, 1080)
        val cases =
            listOf(
                Triple(90, false, 90) to 0,
                Triple(270, true, 90) to 0,
                Triple(90, true, 90) to 180,
                Triple(90, false, 270) to 180,
                Triple(270, true, 270) to 180,
            )
        for ((given, turn) in cases) {
            val (orientation, front, display) = given
            renderer.setDisplayRotation(display)
            val time = time()
            camera(orientation, front).grid(2, 2, sensorQuadrants(turn), time)
            encoder
                .at(time)
                .assertGrid("sensor at $orientation, front $front, display $display", 2, 2, UPRIGHT)
        }
    }

    @Test
    fun theEncoderGetsEveryFrameWhileTheViewfinderComesAndGoes() {
        val encoder = readers.reader(540, 960)
        val first = readers.reader(360, 640)
        val second = readers.reader(640, 360)
        encodeTo(encoder.surface, 540, 960)
        val camera = camera(90, front = false)
        val drawn = ArrayList<Long>()
        val received = ArrayList<Long>()
        val frames = { count: Int ->
            repeat(count) {
                val time = time()
                camera.grid(2, 2, sensorQuadrants(90), time)
                drawn += time
                received += encoder.next().timeNs
            }
        }
        frames(10)
        renderer.setViewfinder(first.surface)
        frames(10)
        renderer.setViewfinder(second.surface)
        frames(10)
        renderer.setViewfinder(null)
        frames(1)
        readers.settle()
        val shownFirst = first.received
        val shownSecond = second.received
        frames(10)
        readers.settle()
        assertEquals(drawn, received)
        assertTrue(shownFirst in 1..11)
        assertTrue(shownSecond in 1..11)
        assertEquals(shownFirst, first.received)
        assertEquals(shownSecond, second.received)
        first.next().assertGrid("first viewfinder", 2, 2, UPRIGHT)
        second.next().assertGrid("second viewfinder", 2, 2, UPRIGHT)
    }

    @Test
    fun aViewfinderThatGoesAwayUnannouncedDoesNotStopTheEncoder() {
        val encoder = readers.reader(540, 960)
        val viewfinder = readers.reader(360, 640)
        encodeTo(encoder.surface, 540, 960)
        renderer.setViewfinder(viewfinder.surface)
        val camera = camera(90, front = false)
        val before = time()
        camera.grid(2, 2, sensorQuadrants(90), before)
        encoder.at(before)
        viewfinder.next()
        viewfinder.close()
        repeat(5) {
            val time = time()
            camera.grid(2, 2, sensorQuadrants(90), time)
            encoder.at(time).assertGrid("after the viewfinder went", 2, 2, UPRIGHT)
        }
    }

    @Test
    fun anEncoderSurfaceThatIsAlreadyReleasedIsReported() {
        val gone = readers.reader(540, 960)
        gone.close()
        encodeTo(gone.surface, 540, 960)
        assertNotNull(encoderFailures.poll(WAIT_SECONDS, TimeUnit.SECONDS))
    }

    @Test
    fun anEncoderThatGoesAwayMidStreamIsReportedOnceAndEncodingCanStartAgain() {
        val encoder = readers.reader(540, 960)
        encodeTo(encoder.surface, 540, 960)
        val camera = camera(90, front = false)
        val before = time()
        camera.grid(2, 2, sensorQuadrants(90), before)
        encoder.at(before)
        encoder.close()
        camera.grid(2, 2, sensorQuadrants(90), time())
        assertNotNull(encoderFailures.poll(WAIT_SECONDS, TimeUnit.SECONDS))
        camera.grid(2, 2, sensorQuadrants(90), time())
        stopEncoding()
        val next = readers.reader(540, 960)
        encodeTo(next.surface, 540, 960)
        val after = time()
        camera.grid(2, 2, sensorQuadrants(90), after)
        next.at(after).assertGrid("after starting again", 2, 2, UPRIGHT)
        assertTrue(encoderFailures.isEmpty())
    }

    @Test
    fun aWriterCancelledMidStreamIsReported() {
        val format = VideoFormat(1080, 1920, 30, VideoFormat.CAMERA_BITRATE)
        val writer =
            SegmentWriter(
                SegmentFolder(outputDirectory("renderer-writer-cancelled")),
                format,
                audio = false,
                onSegment = {},
                onFailure = {},
            )
        encodeTo(writer.inputSurface, format.width, format.height)
        camera(90, front = false).grid(2, 2, sensorQuadrants(90), CaptureClock.nowNs())
        writer.cancel()
        assertNotNull(encoderFailures.poll(WAIT_SECONDS, TimeUnit.SECONDS))
    }

    @Test
    fun anEncoderThatGoesAwayAfterEncodingStoppedIsNotReported() {
        val encoder = readers.reader(540, 960)
        encodeTo(encoder.surface, 540, 960)
        val camera = camera(90, front = false)
        val before = time()
        camera.grid(2, 2, sensorQuadrants(90), before)
        encoder.at(before)
        stopEncoding()
        encoder.close()
        camera.grid(2, 2, sensorQuadrants(90), time())
        stopEncoding()
        assertTrue(encoderFailures.isEmpty())
    }

    @Test
    fun aNewRecordingWaitsForItsOwnPictureAndThenHoldsIt() {
        val camera = camera(0, front = false, width = 320, height = 568)
        val first = readers.reader(320, 568)
        encodeTo(first.surface, 320, 568)
        camera.grid(2, 2, UPRIGHT, CaptureClock.nowNs())
        first.next().assertGrid("previous take", 2, 2, UPRIGHT)
        stopEncoding()

        val next = readers.reader(320, 568)
        val preview = readers.reader(320, 568)
        encodeTo(next.surface, 320, 568)
        renderer.setViewfinder(preview.surface)
        preview.next().assertGrid("retained preview", 2, 2, UPRIGHT)
        assertFalse(next.receivedWithin(2 * HOLD_NS))

        val fresh = CaptureClock.nowNs()
        camera.grid(2, 2, UPRIGHT.reversed(), fresh)
        val opening = next.next()
        assertEquals(fresh, opening.timeNs)
        opening.assertGrid("first picture", 2, 2, UPRIGHT.reversed())
        val held = next.next()
        assertTrue(held.timeNs - fresh >= HOLD_NS - HANDLER_ROUNDING_NS)
        held.assertGrid("held picture", 2, 2, UPRIGHT.reversed())
    }

    @Test
    fun aRepeatedPreviewStampCannotOpenARecording() {
        val camera = camera(0, front = false, width = 320, height = 568)
        val preview = readers.reader(320, 568)
        renderer.setViewfinder(preview.surface)
        val cached = time()
        camera.grid(2, 2, UPRIGHT, cached)
        preview.next()

        val encoder = readers.reader(320, 568)
        encodeTo(encoder.surface, 320, 568)
        camera.grid(2, 2, UPRIGHT, cached)
        preview.next()
        val fresh = time()
        camera.grid(2, 2, UPRIGHT.reversed(), fresh)
        val opening = encoder.next()
        assertEquals(fresh, opening.timeNs)
        opening.assertGrid("first distinct input", 2, 2, UPRIGHT.reversed())
    }

    @Test
    fun aNewEncoderDoesNotInheritThePreviousTimestamp() {
        val previous = camera(0, front = false, width = 320, height = 568)
        val first = readers.reader(320, 568)
        encodeTo(first.surface, 320, 568)
        previous.grid(2, 2, UPRIGHT, time())
        first.next()
        stopEncoding()

        val camera = camera(0, front = false, width = 320, height = 568)
        val next = readers.reader(320, 568)
        val preview = readers.reader(320, 568)
        encodeTo(next.surface, 320, 568)
        renderer.setViewfinder(preview.surface)
        preview.next()
        val fresh = CaptureClock.nowNs()
        camera.grid(2, 2, UPRIGHT.reversed(), fresh)
        preview.next().assertGrid("new preview", 2, 2, UPRIGHT.reversed())
        camera.grid(2, 2, UPRIGHT, time())
        val opening = next.next()
        assertEquals(fresh, opening.timeNs)
        opening.assertGrid("new timestamp range", 2, 2, UPRIGHT.reversed())
    }

    @Test
    fun theLastFrameIsRepeatedToTheEncoderWhileNoNewFrameComes() {
        val encoder = readers.reader(540, 960)
        encodeTo(encoder.surface, 540, 960)
        val drawn = CaptureClock.nowNs()
        camera(90, front = false).grid(2, 2, sensorQuadrants(90), drawn)
        val original = encoder.next()
        assertEquals(drawn, original.timeNs)
        val repeated = encoder.next()
        val again = encoder.next()
        val first = repeated.timeNs - original.timeNs
        val second = again.timeNs - repeated.timeNs
        assertTrue("first repeat after $first ns", first >= HOLD_NS - HANDLER_ROUNDING_NS)
        assertTrue("second repeat after $second ns", second >= HOLD_NS - HANDLER_ROUNDING_NS)
        assertTrue(again.timeNs <= CaptureClock.nowNs())
        repeated.assertGrid("first repeat", 2, 2, UPRIGHT)
        again.assertGrid("second repeat", 2, 2, UPRIGHT)
    }

    @Test
    fun theLastFrameIsHeldWhileTheRecordedAppIsOutOfSight() {
        val encoder = readers.reader(320, 568)
        encodeTo(encoder.surface, 320, 568)
        val app = camera(0, front = false, width = 320, height = 568)
        val before = CaptureClock.nowNs()
        app.grid(2, 2, UPRIGHT, before)
        encoder.at(before).assertGrid("in sight", 2, 2, UPRIGHT)

        renderer.setOutOfSight(true)
        app.grid(2, 2, List(4) { Color.BLACK }, CaptureClock.nowNs())
        repeat(2) { encoder.next().assertGrid("out of sight", 2, 2, UPRIGHT) }

        renderer.setOutOfSight(false)
        app.grid(2, 2, UPRIGHT.reversed(), CaptureClock.nowNs())
        val held = UPRIGHT.map(::name)
        generateSequence(encoder::next)
            .first { picture -> picture.grid(2, 2).map(::name) != held }
            .assertGrid("back in sight", 2, 2, UPRIGHT.reversed())
    }

    @Test
    fun theLastFrameOutlivesItsCameraAndTheNextCameraCarriesOn() {
        val encoder = readers.reader(1080, 1920)
        encodeTo(encoder.surface, 1080, 1920)
        val before = time()
        camera(90, front = false).grid(2, 2, sensorQuadrants(90), before)
        encoder.at(before).assertGrid("back camera", 2, 2, UPRIGHT)
        painter?.release()
        painter = null
        val viewfinder = readers.reader(360, 640)
        renderer.setViewfinder(viewfinder.surface)
        viewfinder.next().assertGrid("held frame, camera gone", 2, 2, UPRIGHT)
        val front = camera(270, front = true)
        val held = readers.reader(360, 640)
        renderer.setViewfinder(held.surface)
        held.next().assertGrid("held frame, next camera attached", 2, 2, UPRIGHT)
        val after = time()
        front.grid(2, 2, sensorQuadrants(270), after)
        encoder.at(after).assertGrid("front camera", 2, 2, UPRIGHT)
        held
            .next()
            .assertGrid(
                "front camera in the viewfinder",
                2,
                2,
                listOf(UPRIGHT[1], UPRIGHT[0], UPRIGHT[3], UPRIGHT[2]),
            )
    }

    @Test
    fun aCameraWithItsOwnClockIsStampedOnTheCaptureClock() {
        val encoder = readers.reader(540, 960)
        encodeTo(encoder.surface, 540, 960)
        val camera = camera(90, front = false, realtime = false)
        val before = CaptureClock.nowNs()
        camera.grid(2, 2, sensorQuadrants(90), 7_000_000_000)
        val first = encoder.next()
        val after = CaptureClock.nowNs()
        assertTrue(first.timeNs in before..after)
        camera.grid(2, 2, sensorQuadrants(90), 7_000_000_000 + AHEAD_NS)
        encoder.at(first.timeNs + AHEAD_NS)
    }

    @Test
    fun aCameraWhoseStampsTrailTheCaptureClockIsStampedOnArrival() {
        val encoder = readers.reader(540, 960)
        encodeTo(encoder.surface, 540, 960)
        val camera = camera(90, front = false)
        val before = CaptureClock.nowNs()
        camera.grid(2, 2, sensorQuadrants(90), before / 2)
        val first = encoder.next()
        val after = CaptureClock.nowNs()
        assertTrue(first.timeNs in before..after)
        camera.grid(2, 2, sensorQuadrants(90), before / 2 + AHEAD_NS)
        encoder.at(first.timeNs + AHEAD_NS)
    }

    @Test
    fun framesThroughTheRendererBecomeUprightTwoSecondSegments() {
        val directory = outputDirectory("renderer-to-encoder")
        val segments = Collections.synchronizedList(ArrayList<Segment>())
        val failures = Collections.synchronizedList(ArrayList<SegmentWriterException>())
        val format = VideoFormat(1080, 1920, 30, VideoFormat.CAMERA_BITRATE)
        val writer =
            SegmentWriter(
                SegmentFolder(directory),
                format,
                audio = false,
                onSegment = { segments += it },
                onFailure = { failures += it },
            )
        val shown = readers.reader(108, 192)
        renderer.setViewfinder(shown.surface)
        encodeTo(writer.inputSurface, format.width, format.height)
        val camera = camera(270, front = true)
        val start = time()
        for (frame in 0 until 150) {
            val turned = frame >= 75
            camera.grid(
                2,
                2,
                if (turned) sensorQuadrants(270).reversed() else sensorQuadrants(270),
                start + frame * 1_000_000_000L / 30,
            )
            shown.next()
        }
        stopEncoding()
        val finished = CompletableFuture<Result<Double>>()
        writer.finish(null, finished::complete)
        assertEquals(5.0, finished.get(2 * WAIT_SECONDS, TimeUnit.SECONDS).getOrThrow(), 0.001)
        assertTrue(failures.isEmpty())
        assertTrue(encoderFailures.isEmpty())
        val video = RecordedTrack(directory, segments.toList())
        video.assertWellFormed(90_000.0)
        assertEquals(listOf(2.0, 2.0, 1.0), video.media.map { it.duration })
        assertEquals(listOf(60, 60, 30), video.media.map { video.fragment(it).samples.size })
        val decoded =
            decodedFrames(video.joined("video.mp4")) { it.grid(2, 2).map(::name) }.map { it.second }
        assertEquals(
            List(75) { UPRIGHT.map(::name) } + List(75) { UPRIGHT.reversed().map(::name) },
            decoded,
        )
    }

    private companion object {
        const val FRAME_NS = 33_333_333L
        const val HOLD_NS = 500_000_000L
        const val HANDLER_ROUNDING_NS = 1_000_000L
        const val AHEAD_NS = 3_600_000_000_000L
        val UPRIGHT = listOf(Color.RED, Color.GREEN, Color.BLUE, Color.YELLOW)
    }
}
