package so.cap.kit

import kotlin.math.PI
import kotlin.math.roundToInt
import kotlin.math.sin
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RecordingMetersTest {
    private fun tone(frames: Int, amplitude: Double): ByteArray {
        val pcm = ByteArray(frames * 2)
        repeat(frames) { frame ->
            val value = (sin(2 * PI * 440 * frame / 48_000) * amplitude * 32_767).roundToInt()
            pcm[frame * 2] = value.toByte()
            pcm[frame * 2 + 1] = (value shr 8).toByte()
        }
        return pcm
    }

    @Test
    fun aSecondOfSoundIsReportedThirtyTimesHoweverItIsSliced() {
        for (slice in listOf(960, 1_024, 4_800)) {
            val levels = ArrayList<Float>()
            val meter = SoundLevel(48_000) { levels += it }
            var left = 48_000
            while (left > 0) {
                val frames = minOf(slice, left)
                meter.add(tone(frames, 0.2))
                left -= frames
            }
            assertEquals(30, levels.size)
        }
    }

    @Test
    fun louderSoundReadsHigherAndSilenceSettlesAtZero() {
        val levels = ArrayList<Float>()
        val meter = SoundLevel(48_000) { levels += it }
        meter.add(ByteArray(3_200))
        assertEquals(0f, levels.last(), 0f)
        meter.add(tone(1_600, 0.02))
        val quiet = levels.last()
        meter.add(tone(1_600, 0.3))
        val loud = levels.last()
        assertTrue("$quiet $loud", quiet in 0.1f..0.6f && loud > quiet + 0.2f)
        meter.add(ByteArray(3_200))
        assertTrue(levels.last() in 0.1f..loud * 0.95f)
        meter.add(ByteArray(3_200 * 40))
        assertEquals(0f, levels.last(), 0f)
    }

    @Test
    fun speedCountsOnlyTheTimeSomethingWasMoving() {
        val speed = TransferSpeed()
        assertNull(speed.bytesPerSecond())
        speed.started(0)
        speed.finished(1_000_000, 500_000_000)
        speed.started(2_000_000_000)
        speed.finished(1_000_000, 2_500_000_000)
        assertEquals(2_000_000L, speed.bytesPerSecond())
    }

    @Test
    fun transfersAtTheSameTimeShareTheClockAndOldOnesFade() {
        val speed = TransferSpeed(windowNanos = 5_000_000_000)
        speed.started(0)
        speed.started(0)
        speed.finished(1_000_000, 500_000_000)
        speed.finished(1_000_000, 1_000_000_000)
        assertEquals(2_000_000L, speed.bytesPerSecond())
        speed.started(60_000_000_000)
        speed.finished(100_000, 61_000_000_000)
        assertEquals(100_000L, speed.bytesPerSecond())
    }

    @Test
    fun spaceCountsWhatIsStillOwedToTheFinishedFile() {
        val free = RecordingSpace.RESERVE_BYTES + 100_000_000
        assertEquals(100L, RecordingSpace(8_000_000, copies = 1).secondsLeft(free))
        val studio = RecordingSpace(8_000_000, copies = 2)
        assertEquals(50L, studio.secondsLeft(free))
        studio.recorded(60_000_000, 60.0)
        assertEquals(20L, studio.secondsLeft(free))
        studio.recorded(60_000_000, 60.0)
        assertEquals(0L, studio.secondsLeft(free))
        assertEquals(0L, studio.secondsLeft(RecordingSpace.RESERVE_BYTES))
    }

    @Test
    fun aQuietScreenPromisesMoreTimeButNeverMoreThanFourTimesThePlan() {
        val space = RecordingSpace(8_000_000, copies = 1)
        val free = RecordingSpace.RESERVE_BYTES + 100_000_000
        space.recorded(100_000, 2.0)
        assertEquals(100L, space.secondsLeft(free))
        space.recorded(100_000, 20.0)
        assertEquals(400L, space.secondsLeft(free))
        space.recorded(100_000_000, 28.0)
        assertTrue(space.secondsLeft(free) < 100)
    }

    @Test
    fun recordedTimeStartsAtTheFirstFrameAndLeavesOutPauses() {
        val time = RecordedTime()
        assertEquals(0L, time.elapsedNanos(5_000))
        time.start(1_000)
        time.start(3_000)
        assertEquals(4_000L, time.elapsedNanos(5_000))
        time.pause(5_000)
        assertEquals(4_000L, time.elapsedNanos(9_000))
        time.resume(9_000)
        assertEquals(5_000L, time.elapsedNanos(10_000))
    }

    @Test
    fun aPauseBeforeTheFirstFrameRecordsNothing() {
        val time = RecordedTime()
        time.pause(1_000)
        time.start(2_000)
        assertEquals(0L, time.elapsedNanos(8_000))
        time.resume(9_000)
        assertEquals(1_000L, time.elapsedNanos(10_000))
    }
}
