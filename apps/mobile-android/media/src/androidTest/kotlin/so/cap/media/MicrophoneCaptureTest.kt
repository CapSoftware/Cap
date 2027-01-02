package so.cap.media

import android.Manifest
import java.util.Collections
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

class MicrophoneCaptureTest {
    private class Buffer(val frames: Int, val timeUs: Long, val arrivedUs: Long)

    private val buffers = Collections.synchronizedList(ArrayList<Buffer>())
    @Volatile private var enough = CompletableFuture<Unit>()
    @Volatile private var stopped = false
    @Volatile private var deliveredAfterStop = false
    @Volatile private var oddLength = false

    private val microphone = MicrophoneCapture { pcm, timeUs ->
        if (stopped) deliveredAfterStop = true
        if (pcm.size % AudioEncoder.BYTES_PER_FRAME != 0) oddLength = true
        buffers += Buffer(pcm.size / AudioEncoder.BYTES_PER_FRAME, timeUs, CaptureClock.nowUs())
        if (buffers.sumOf { it.frames } >= AudioEncoder.SAMPLE_RATE) enough.complete(Unit)
    }

    @Before
    fun setUp() {
        grant(Manifest.permission.RECORD_AUDIO)
    }

    @After
    fun tearDown() {
        microphone.stop()
    }

    private fun recordASecond(): List<Buffer> {
        buffers.clear()
        enough = CompletableFuture()
        stopped = false
        assertTrue(microphone.start())
        enough.get(WAIT_SECONDS, TimeUnit.SECONDS)
        microphone.stop()
        stopped = true
        return buffers.toList()
    }

    @Test
    fun aSecondOfSoundArrivesAsFortyEightKilohertzMonoOnTheCaptureClock() {
        val before = CaptureClock.nowUs()
        val recorded = recordASecond()
        val after = CaptureClock.nowUs()
        assertFalse(oddLength)
        assertTrue(recorded.sumOf { it.frames } >= AudioEncoder.SAMPLE_RATE)
        assertTrue(recorded.first().timeUs in before - 1_000_000..after)
        var expected = recorded.first().timeUs
        for (buffer in recorded) {
            assertEquals(expected.toDouble(), buffer.timeUs.toDouble(), 50_000.0)
            assertTrue(buffer.timeUs <= buffer.arrivedUs)
            expected = buffer.timeUs + buffer.frames * 1_000_000L / AudioEncoder.SAMPLE_RATE
        }
        val spanUs = recorded.last().arrivedUs - recorded.first().arrivedUs
        val soundUs =
            recorded.dropLast(1).sumOf { it.frames } * 1_000_000L / AudioEncoder.SAMPLE_RATE
        assertEquals(soundUs.toDouble(), spanUs.toDouble(), 250_000.0)
    }

    @Test
    fun stoppingEndsDeliveryAndItCanStartAgain() {
        recordASecond()
        assertFalse(deliveredAfterStop)
        microphone.stop()
        val again = recordASecond()
        assertFalse(deliveredAfterStop)
        assertTrue(again.sumOf { it.frames } >= AudioEncoder.SAMPLE_RATE)
    }

    @Test
    fun startingTwiceKeepsOneRecorder() {
        assertTrue(microphone.start())
        assertTrue(microphone.start())
        microphone.stop()
        stopped = true
        assertFalse(deliveredAfterStop)
    }
}
