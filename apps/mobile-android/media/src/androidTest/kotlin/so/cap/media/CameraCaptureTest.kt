package so.cap.media

import android.Manifest
import android.graphics.ImageFormat
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CameraMetadata
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.CaptureResult
import android.hardware.camera2.TotalCaptureResult
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.util.Range
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.Collections
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executor
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.math.abs
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test

class CameraCaptureTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val manager = instrumentation.targetContext.getSystemService(CameraManager::class.java)
    private val events = LinkedBlockingQueue<CameraCapture.Event>()
    private val readers = FrameReaders()
    private val watcher = HandlerThread("camera-watcher").apply { start() }
    private val takes = ArrayList<Take>()
    private lateinit var renderer: GlFrameRenderer
    private lateinit var capture: CameraCapture

    private inner class Take(name: String, audio: Boolean) {
        val directory = outputDirectory(name)
        val failures: MutableList<String> = Collections.synchronizedList(ArrayList())
        private val segments = Collections.synchronizedList(ArrayList<Segment>())
        private val arrivals = ConcurrentHashMap<Int, CompletableFuture<Unit>>()
        private val notes = ArrayList<String>()
        private val writer =
            SegmentWriter(
                SegmentFolder(directory),
                FORMAT,
                audio,
                onSegment = {
                    segments += it
                    if (it.track == SegmentTrack.VIDEO) arrival(it.index).complete(Unit)
                },
                onFailure = { failures += it.message.orEmpty() },
            )
        private val microphone = if (audio) MicrophoneCapture(writer::appendAudio) else null
        private var settled = false

        init {
            takes += this
        }

        val video: RecordedTrack
            get() = track(SegmentTrack.VIDEO)

        val sound: RecordedTrack
            get() = track(SegmentTrack.AUDIO)

        fun start() {
            microphone?.let { assertTrue(it.start()) }
            renderer.startEncoding(writer.inputSurface, FORMAT.width, FORMAT.height) {
                failures += "The renderer lost the encoder."
            }
        }

        fun awaitVideoSegment(index: Int) {
            arrival(index).get(WAIT_SECONDS, TimeUnit.SECONDS)
        }

        fun note(text: String) {
            notes += text
        }

        fun stop(): Double {
            microphone?.stop()
            val stopped = CompletableFuture<Unit>()
            renderer.stopEncoding { stopped.complete(Unit) }
            stopped.get(WAIT_SECONDS, TimeUnit.SECONDS)
            val finished = CompletableFuture<Result<Double>>()
            writer.finish(CaptureClock.nowUs(), finished::complete)
            val result = finished.get(2 * WAIT_SECONDS, TimeUnit.SECONDS)
            settled = true
            val duration = result.getOrThrow()
            val lines = ArrayList<String>()
            lines += "video codec=${writer.videoCodecName} audio codec=${writer.audioCodecName}"
            lines += "duration=$duration"
            lines += notes
            for (segment in segments.toList()) {
                val detail =
                    if (segment.isInitialization) {
                        ""
                    } else {
                        val samples = track(segment.track).fragment(segment).samples
                        " duration=${segment.duration} samples=${samples.size}" +
                            " longest=${samples.maxOf { it.duration }}"
                    }
                lines += "${segment.fileName} bytes=${segment.bytes}$detail"
            }
            File(directory, "summary.txt").writeText(lines.joinToString("\n", postfix = "\n"))
            return duration
        }

        fun abandon() {
            if (settled) return
            microphone?.stop()
            writer.cancel()
        }

        private fun arrival(index: Int) = arrivals.computeIfAbsent(index) { CompletableFuture() }

        private fun track(track: SegmentTrack) =
            RecordedTrack(directory, segments.toList().filter { it.track == track })
    }

    @Before
    fun setUp() {
        grant(Manifest.permission.CAMERA)
        grant(Manifest.permission.RECORD_AUDIO)
        renderer = GlFrameRenderer()
        capture = CameraCapture(instrumentation.targetContext, renderer, onEvent = events::put)
    }

    @After
    fun tearDown() {
        takes.forEach { it.abandon() }
        capture.close()
        awaitCamerasFree()
        renderer.release()
        readers.close()
        watcher.quitSafely()
    }

    private fun cameraFacing(facing: Int): String? =
        manager.cameraIdList.firstOrNull {
            manager.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) == facing
        }

    private fun assumeBothCameras() {
        assumeTrue(
            cameraFacing(CameraMetadata.LENS_FACING_FRONT) != null &&
                cameraFacing(CameraMetadata.LENS_FACING_BACK) != null
        )
    }

    private fun awaitRunning(): CameraCapture.Facing {
        val event = events.poll(WAIT_SECONDS, TimeUnit.SECONDS)
        assertTrue("expected the camera to run, got $event", event is CameraCapture.Event.Running)
        return (event as CameraCapture.Event.Running).facing
    }

    private fun awaitCameraThreadsEnded(): Int {
        val threads = Thread.getAllStackTraces().keys.filter { it.name == CAMERA_THREAD }
        threads.forEach { it.join(WAIT_SECONDS * 1_000) }
        assertFalse(threads.any { it.isAlive })
        return threads.size
    }

    private fun awaitCamerasFree() {
        val ids = manager.cameraIdList.toSet()
        val free = HashSet<String>()
        val allFree = CompletableFuture<Unit>()
        val callback =
            object : CameraManager.AvailabilityCallback() {
                override fun onCameraAvailable(cameraId: String) {
                    free += cameraId
                    if (free.containsAll(ids)) allFree.complete(Unit)
                }

                override fun onCameraUnavailable(cameraId: String) {
                    free -= cameraId
                }
            }
        manager.registerAvailabilityCallback(callback, Handler(watcher.looper))
        try {
            if (ids.isNotEmpty()) allFree.get(WAIT_SECONDS, TimeUnit.SECONDS)
        } finally {
            manager.unregisterAvailabilityCallback(callback)
        }
    }

    private fun openDirectly(id: String): CameraDevice {
        val opened = CompletableFuture<CameraDevice>()
        val handler = Handler(watcher.looper)
        manager.openCamera(
            id,
            Executor { handler.post(it) },
            object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    opened.complete(camera)
                }

                override fun onDisconnected(camera: CameraDevice) {
                    camera.close()
                }

                override fun onError(camera: CameraDevice, error: Int) {
                    camera.close()
                    opened.completeExceptionally(IllegalStateException("camera error $error"))
                }
            },
        )
        return opened.get(WAIT_SECONDS, TimeUnit.SECONDS)
    }

    private fun deliveredRate(id: String): Double {
        val characteristics = manager.getCameraCharacteristics(id)
        val sizes =
            characteristics
                .get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
                ?.getOutputSizes(SurfaceTexture::class.java)
                .orEmpty()
                .map { it.width to it.height }
        val (width, height) = CameraChoice.size(sizes)!!
        val rates =
            characteristics
                .get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
                .orEmpty()
                .map { it.lower to it.upper }
        val handler = Handler(watcher.looper)
        val reader = ImageReader.newInstance(width, height, ImageFormat.PRIVATE, 2)
        reader.setOnImageAvailableListener({ it.acquireLatestImage()?.close() }, handler)
        val stamps = LinkedBlockingQueue<Long>()
        val device = openDirectly(id)
        try {
            val configured = CompletableFuture<CameraCaptureSession>()
            device.createCaptureSession(
                SessionConfiguration(
                    SessionConfiguration.SESSION_REGULAR,
                    listOf(OutputConfiguration(reader.surface)),
                    Executor { handler.post(it) },
                    object : CameraCaptureSession.StateCallback() {
                        override fun onConfigured(session: CameraCaptureSession) {
                            configured.complete(session)
                        }

                        override fun onConfigureFailed(session: CameraCaptureSession) {
                            configured.completeExceptionally(IllegalStateException("no session"))
                        }
                    },
                )
            )
            val request = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD)
            request.addTarget(reader.surface)
            CameraChoice.frameRate(rates)?.let {
                request.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, Range(it.first, it.second))
            }
            configured
                .get(WAIT_SECONDS, TimeUnit.SECONDS)
                .setRepeatingRequest(
                    request.build(),
                    object : CameraCaptureSession.CaptureCallback() {
                        override fun onCaptureCompleted(
                            session: CameraCaptureSession,
                            request: CaptureRequest,
                            result: TotalCaptureResult,
                        ) {
                            result.get(CaptureResult.SENSOR_TIMESTAMP)?.let(stamps::put)
                        }
                    },
                    handler,
                )
            val times =
                List(SETTLING_FRAMES + PACE_FRAMES) {
                        stamps.poll(WAIT_SECONDS, TimeUnit.SECONDS)!!
                    }
                    .drop(SETTLING_FRAMES)
            return (times.size - 1) * 1e9 / (times.last() - times.first())
        } finally {
            device.close()
            awaitCamerasFree()
            reader.close()
        }
    }

    // A host too busy to run the camera at its frame rate fails the real-time checks whatever this
    // code does. So each recording is preceded and followed by a measurement of what its cameras
    // hand to a plain reader, by their own timestamps, and those checks are made only if both
    // kept up. Everything that holds at any frame rate is asserted before that.
    private inner class Pace(private vararg val lenses: Int) {
        private val before = slowest()

        fun assumeKeptUp(take: Take) {
            capture.close()
            awaitCamerasFree()
            val after = slowest()
            File(take.directory, "camera-rate.txt").writeText("before=$before after=$after\n")
            val rate = minOf(before, after)
            assumeTrue("the cameras delivered $rate frames a second", rate >= REAL_TIME_RATE)
        }

        private fun slowest() = lenses.minOf {
            deliveredRate(cameraFacing(it) ?: manager.cameraIdList[0])
        }
    }

    private fun assertCutAtTheMarks(track: RecordedTrack, segments: Int) {
        for (segment in track.media.take(segments)) {
            val fragment = track.fragment(segment)
            val mark = (fragment.baseTime / MARK_TICKS + 1) * MARK_TICKS
            var time = fragment.baseTime
            for ((index, sample) in fragment.samples.withIndex()) {
                val missed = index > 0 && sample.sync && time >= mark
                assertFalse("${segment.fileName} runs past the key frame at $time", missed)
                time += sample.duration
            }
            assertTrue("${segment.fileName} ends at $time, before its mark", time >= mark)
        }
    }

    private fun assertOnTheBeat(track: RecordedTrack, segments: Int) {
        var end = 0.0
        for ((index, segment) in track.media.take(segments).withIndex()) {
            end += segment.duration
            val late = end - 2.0 * (index + 1)
            assertTrue("${segment.fileName} ends $late s after its mark", late in 0.0..LATEST_CUT)
        }
    }

    @Test
    fun tenSecondsFromTheCameraAndTheMicrophoneBecomeTwoSecondSegments() {
        assumeTrue(manager.cameraIdList.isNotEmpty())
        val pace = Pace(CameraMetadata.LENS_FACING_BACK)
        capture.open(CameraCapture.Facing.BACK)
        awaitRunning()
        val take = Take("camera-ten-seconds", audio = true)
        take.start()
        take.awaitVideoSegment(5)
        val duration = take.stop()
        assertTrue(take.failures.isEmpty())
        val video = take.video
        val sound = take.sound
        video.assertWellFormed(90_000.0)
        sound.assertWellFormed(48_000.0)
        assertTrue(video.media.size in 5..6)
        assertCutAtTheMarks(video, 5)
        assertTrue(duration >= 10.0)
        assertEquals(duration, video.length, 0.001)
        assertTrue(sound.length - duration in -SAMPLE..SOUND_OVERRUN)
        video.joined("video.mp4")
        sound.joined("audio.mp4")
        pace.assumeKeptUp(take)
        assertOnTheBeat(video, 5)
        assertTrue(duration <= 12.0)
        val frames = video.media.sumOf { video.fragment(it).samples.size }
        assertTrue("$frames frames in $duration s", frames / duration in 25.0..31.0)
    }

    @Test
    fun aViewfinderComingAndGoingLeavesTheSegmentsOnTheirBeat() {
        assumeTrue(manager.cameraIdList.isNotEmpty())
        val pace = Pace(CameraMetadata.LENS_FACING_FRONT)
        capture.open(CameraCapture.Facing.FRONT)
        awaitRunning()
        val first = readers.reader(540, 960)
        val second = readers.reader(960, 540)
        val take = Take("camera-viewfinder", audio = false)
        renderer.setViewfinder(first.surface)
        take.start()
        take.awaitVideoSegment(1)
        renderer.setViewfinder(second.surface)
        take.awaitVideoSegment(2)
        renderer.setViewfinder(null)
        take.awaitVideoSegment(3)
        take.stop()
        assertTrue(take.failures.isEmpty())
        take.video.assertWellFormed(90_000.0)
        assertCutAtTheMarks(take.video, 3)
        assertTrue(first.received > 0)
        assertTrue(second.received > 0)
        pace.assumeKeptUp(take)
        assertOnTheBeat(take.video, 3)
    }

    private fun takeWithAFlip(name: String, before: Int, after: Int): Take {
        capture.open(CameraCapture.Facing.FRONT)
        assertEquals(CameraCapture.Facing.FRONT, awaitRunning())
        val take = Take(name, audio = true)
        take.start()
        take.awaitVideoSegment(before)
        val asked = CaptureClock.nowUs()
        capture.flip()
        assertEquals(CameraCapture.Facing.BACK, awaitRunning())
        take.note("flip took ${(CaptureClock.nowUs() - asked) / 1_000} ms to run again")
        take.awaitVideoSegment(before + after)
        val duration = take.stop()
        assertTrue(take.failures.isEmpty())
        assertEquals(duration, take.video.length, 0.001)
        take.video.joined("video.mp4")
        take.sound.joined("audio.mp4")
        return take
    }

    @Test
    fun aFlipMidRecordingKeepsOneRecordingWithoutAGap() {
        assumeBothCameras()
        val pace = Pace(CameraMetadata.LENS_FACING_FRONT, CameraMetadata.LENS_FACING_BACK)
        val take = takeWithAFlip("camera-flip", before = 2, after = 3)
        val video = take.video
        video.assertWellFormed(90_000.0)
        take.sound.assertWellFormed(48_000.0)
        assertTrue(video.media.size in 5..6)
        assertCutAtTheMarks(video, 5)
        assertTrue(take.sound.length - video.length in -SAMPLE..SOUND_OVERRUN)
        pace.assumeKeptUp(take)
        for (segment in video.media.take(5)) {
            assertTrue(segment.fileName, segment.duration in 1.0..2.0 + LONGEST_GAP)
            val longest = video.fragment(segment).samples.maxOf { it.duration } / 90_000.0
            assertTrue("${segment.fileName} holds a frame for $longest s", longest <= LONGEST_GAP)
        }
    }

    @Test
    fun aGradientSceneStaysUprightAndUnmirroredAcrossAFlip() {
        assumeBothCameras()
        assumeTrue(InstrumentationRegistry.getArguments().getString("cameraScene") == "gradient")
        val take = takeWithAFlip("camera-flip-gradient", before = 1, after = 2)
        val frames =
            decodedFrames(take.video.joined("video.mp4")) { picture ->
                listOf(0.1f to 0.5f, 0.9f to 0.5f, 0.5f to 0.1f, 0.5f to 0.9f).map { (x, y) ->
                    picture.raw(x, y)
                }
            }
        assertEquals(take.video.media.sumOf { take.video.fragment(it).samples.size }, frames.size)
        for ((time, points) in frames) {
            val (left, right, top, bottom) = points
            val message = "frame at $time us"
            assertTrue(message, red(right) - red(left) > 40)
            assertTrue(message, green(bottom) - green(top) > 60)
            assertTrue(message, abs(red(bottom) - red(top)) < 25)
            assertTrue(message, abs(green(right) - green(left)) < 25)
        }
    }

    @Test
    fun aCameraTakenByAnotherClientIsReportedAsInterruptedAndCanBeOpenedAgain() {
        val id = cameraFacing(CameraMetadata.LENS_FACING_BACK)
        assumeTrue(id != null)
        capture.open(CameraCapture.Facing.BACK)
        awaitRunning()
        val other = openDirectly(id!!)
        assertEquals(CameraCapture.Event.Interrupted, events.poll(WAIT_SECONDS, TimeUnit.SECONDS))
        other.close()
        awaitCamerasFree()
        capture.open(CameraCapture.Facing.BACK)
        assertEquals(CameraCapture.Facing.BACK, awaitRunning())
    }

    @Test
    fun aDeviceWithoutACameraReportsThatItIsNotAvailable() {
        assumeTrue(manager.cameraIdList.isEmpty())
        capture.open(CameraCapture.Facing.FRONT)
        val event = events.poll(WAIT_SECONDS, TimeUnit.SECONDS)
        assertEquals(
            "This device's camera isn't available.",
            (event as CameraCapture.Event.Failed).message,
        )
    }

    @Test
    fun aFlipWithOnlyOneCameraKeepsThatCameraRunning() {
        assumeTrue(manager.cameraIdList.size == 1)
        capture.open(CameraCapture.Facing.BACK)
        val facing = awaitRunning()
        capture.flip()
        assertEquals(facing, awaitRunning())
    }

    @Test
    fun twentyOpenAndCloseCyclesLeaveNoCameraThreadBehind() {
        assumeTrue(manager.cameraIdList.isNotEmpty())
        val viewfinder = readers.reader(360, 640)
        renderer.setViewfinder(viewfinder.surface)
        repeat(20) { cycle ->
            capture.open(
                if (cycle % 2 == 0) CameraCapture.Facing.BACK else CameraCapture.Facing.FRONT
            )
            awaitRunning()
            viewfinder.fresh()
            capture.close()
            awaitCamerasFree()
        }
        assertTrue(awaitCameraThreadsEnded() <= 1)
    }

    @Test
    fun aBurstOfOpenCloseAndOpenAlwaysEndsWithTheLastCameraRunning() {
        assumeBothCameras()
        repeat(BURSTS) {
            repeat(TRAIN) {
                capture.open(CameraCapture.Facing.BACK)
                capture.close()
            }
            capture.open(CameraCapture.Facing.FRONT)
            var running = awaitRunning()
            while (running != CameraCapture.Facing.FRONT) running = awaitRunning()
            capture.close()
            awaitCameraThreadsEnded()
            awaitCamerasFree()
        }
    }

    private fun red(colour: Int) = android.graphics.Color.red(colour)

    private fun green(colour: Int) = android.graphics.Color.green(colour)

    private companion object {
        const val CAMERA_THREAD = "so.cap.media.CameraCapture"
        const val BURSTS = 300
        const val TRAIN = 50
        const val MARK_TICKS = 180_000L
        const val REAL_TIME_RATE = 29.0
        const val SETTLING_FRAMES = 5
        const val PACE_FRAMES = 31
        const val LATEST_CUT = 0.25
        const val LONGEST_GAP = 0.6
        const val SAMPLE = 1.0 / 48_000
        const val SOUND_OVERRUN = 1.0 / 30 + 1_024.0 / 48_000
        val FORMAT = VideoFormat(1080, 1920, 30, VideoFormat.CAMERA_BITRATE)
    }
}
