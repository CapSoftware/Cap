package so.cap.kit

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class SpeechPiecesTest {
    @get:Rule val folder = TemporaryFolder()

    private fun next(sound: SoundLevels, from: Double = 0.0, wanted: Double = 8.0) =
        SpeechPieces.next(sound, from, wanted, complete = true)

    @Test
    fun aPieceEndsInTheQuietBetweenTwoWords() {
        val sound = sound(20.0, 0.0 to 6.5, 6.9 to 20.0)

        val piece = checkNotNull(next(sound))

        assertTrue(piece.until.toString(), piece.until in 6.5..6.9)
        assertEquals(0.0, piece.spans.single().start, 0.0)
    }

    @Test
    fun aLongSilenceIsLeftOutAndTimesStillPointAtTheRecording() {
        val sound = sound(30.0, 0.0 to 2.0, 12.0 to 14.0, 14.2 to 30.0)

        val piece = checkNotNull(next(sound))

        assertEquals(2, piece.spans.size)
        assertEquals(2.4, piece.spans[0].end, 0.02)
        assertEquals(11.6, piece.spans[1].start, 0.02)
        assertEquals(1.0, piece.sourceTime(1.0), 1e-9)
        assertEquals(12.6, piece.sourceTime(3.4), 0.03)
    }

    @Test
    fun theWholeRecordingIsReadExactlyOnce() {
        val sound = sound(95.0, 0.0 to 21.3, 21.6 to 40.0, 47.0 to 80.0, 80.2 to 95.0)
        var from = 0.0
        var piece = 0
        val spans = mutableListOf<EditRange>()

        while (from < sound.duration) {
            val next = checkNotNull(next(sound, from, SpeechPieces.wanted(piece++)))
            assertTrue(next.until > from)
            assertTrue(next.duration <= SpeechPieces.LENGTHS.last() + 0.5)
            spans += next.spans
            from = next.until
        }

        assertEquals(95.0, from, 1e-9)
        assertTrue(spans.zipWithNext().all { (a, b) -> a.end <= b.start + 1e-6 })
        assertEquals(95.0 - (7.0 - 0.8), spans.sumOf { it.duration }, 0.1)
    }

    @Test
    fun itWaitsForMoreSoundBeforeDecidingWhereToStop() {
        val sound = sound(5.0, 0.0 to 5.0)

        assertNull(SpeechPieces.next(sound, 0.0, 8.0, complete = false))
        assertEquals(5.0, SpeechPieces.next(sound, 0.0, 8.0, complete = true)!!.until, 1e-9)
    }

    @Test
    fun aRecordingOfNothingHasNothingToRead() {
        val piece = checkNotNull(next(sound(10.0)))

        assertTrue(piece.duration <= 0.41)
        assertEquals(10.0, piece.until, 1e-9)
    }

    @Test
    fun theSpoolGivesBackTheSoundOfAPieceAndLeavesNoFileBehind() {
        val file = folder.root.resolve("spool")
        val sound = samples(4.0, 1.0 to 2.0, 3.0 to 4.0)
        val spool = SpeechSpool(file, RATE)
        sound.toList().chunked(1_000).forEach { spool.add(it.toFloatArray()) }
        assertEquals(4.0, spool.seconds, 1e-9)

        val read = spool.read(SpeechPiece(listOf(EditRange(1.0, 1.5), EditRange(3.0, 3.25)), 4.0))
        val expected =
            sound.copyOfRange(RATE, RATE * 3 / 2) + sound.copyOfRange(RATE * 3, RATE * 13 / 4)

        assertArrayEquals(expected, read, 1e-4f)
        spool.close()
        assertFalse(file.exists())
    }

    @Test
    fun phrasesShowBeforeTheirWordsAreKnown() {
        val bursts = SpeechBursts.find(sound(10.0, 1.0 to 1.5, 1.8 to 2.4, 6.0 to 9.0))

        assertEquals(4, bursts.size)
        assertEquals(1.0, bursts[0].start, 0.011)
        assertEquals(1.5, bursts[0].end, 0.011)
        assertEquals(7.5, bursts[3].start, 0.011)
        assertEquals(emptyList<EditRange>(), SpeechBursts.find(sound(3.0)))
    }

    @Test
    fun pausesAreTheSameWhetherTheSoundIsStreamedOrHeldInMemory() {
        val samples = samples(12.0, 0.0 to 3.0, 5.0 to 7.0, 7.3 to 9.0)

        assertEquals(
            Silence.detect(samples, RATE).map { "%.2f %.2f".format(it.start, it.end) },
            Silence.detect(SoundMeter(RATE).apply { add(samples) }.levels()).map {
                "%.2f %.2f".format(it.start, it.end)
            },
        )
    }
}
