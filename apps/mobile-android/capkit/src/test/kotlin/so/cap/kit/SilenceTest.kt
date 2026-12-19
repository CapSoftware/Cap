package so.cap.kit

import kotlin.math.PI
import kotlin.math.sin
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SilenceTest {
    private val rate = 16_000

    private fun clip(vararg parts: Pair<Double, Boolean>, floor: Float = 0.001f): FloatArray {
        val samples = mutableListOf<Float>()
        for ((seconds, speech) in parts) {
            repeat((seconds * rate).toInt()) {
                val index = samples.size
                samples +=
                    if (speech) (0.3 * sin(2 * PI * 300 * index / rate)).toFloat()
                    else floor * sin(2 * PI * 50 * index / rate).toFloat()
            }
        }
        return samples.toFloatArray()
    }

    private fun assertRanges(expected: List<EditRange>, actual: List<EditRange>) {
        assertEquals(expected.size, actual.size)
        expected.zip(actual).forEach { (want, got) ->
            assertEquals(want.start, got.start, 1e-6)
            assertEquals(want.end, got.end, 1e-6)
        }
    }

    private val speech =
        arrayOf(
            0.8 to false,
            1.0 to true,
            2.0 to false,
            1.0 to true,
            0.3 to false,
            1.0 to true,
            1.5 to false,
        )

    @Test
    fun findsLongPausesAndKeepsPaddingAroundSpeech() {
        val ranges = Silence.detect(clip(*speech), rate)

        assertRanges(
            listOf(EditRange(0.0, 0.65), EditRange(1.95, 3.65), EditRange(6.25, 7.6)),
            ranges,
        )
    }

    @Test
    fun aClickInsideAPauseDoesNotSplitIt() {
        val samples = clip(*speech)
        for (index in (2.5 * rate).toInt() until (2.51 * rate).toInt()) samples[index] = 0.9f

        assertRanges(
            listOf(EditRange(0.0, 0.65), EditRange(1.95, 3.65), EditRange(6.25, 7.6)),
            Silence.detect(samples, rate),
        )
    }

    @Test
    fun followsTheNoiseFloorOfANoisyRoom() {
        val ranges = Silence.detect(clip(*speech, floor = 0.02f), rate)

        assertRanges(
            listOf(EditRange(0.0, 0.65), EditRange(1.95, 3.65), EditRange(6.25, 7.6)),
            ranges,
        )
    }

    @Test
    fun treatsDigitalSilenceAsSilence() {
        val ranges = Silence.detect(clip(1.0 to true, 1.0 to false, 1.0 to true, floor = 0f), rate)

        assertRanges(listOf(EditRange(1.15, 1.85)), ranges)
    }

    @Test
    fun aSilentClipIsOneRange() {
        assertRanges(listOf(EditRange(0.0, 2.0)), Silence.detect(clip(2.0 to false), rate))
    }

    @Test
    fun continuousSpeechHasNoSilence() {
        assertTrue(Silence.detect(clip(3.0 to true), rate).isEmpty())
        assertTrue(Silence.detect(FloatArray(10), rate).isEmpty())
    }
}
