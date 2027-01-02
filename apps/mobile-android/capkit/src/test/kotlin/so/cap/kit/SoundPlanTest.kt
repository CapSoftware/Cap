package so.cap.kit

import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SoundPlanTest {
    private fun pieces(vararg clips: EditRange) =
        soundPieces(EditTimeline(4.0045, clips.toList()), 48_000)

    @Test
    fun aTrimTakesItsExactFrames() {
        val piece = pieces(EditRange(0.329, 1.289)).single()

        assertEquals(15_792L, piece.first)
        assertEquals(61_872L, piece.end)
        assertEquals(46_080, piece.length)
        assertFalse(piece.cutBefore || piece.cutAfter)
    }

    @Test
    fun manyCutsEndTogetherWithThePicture() {
        val clips = (0 until 40).map { EditRange(it * 0.1 + 0.0104, it * 0.1 + 0.0771) }
        val timeline = EditTimeline(4.0045, clips)

        val frames = soundPieces(timeline, 48_000).sumOf { it.length.toLong() }

        assertEquals(Math.round(timeline.outputDuration * 48_000), frames)
    }

    @Test
    fun aFastClipFillsLessTimeThanItReads() {
        val piece = pieces(EditRange(1.0, 3.0, 4.0)).single()

        assertEquals(96_000L, piece.end - piece.first)
        assertEquals(24_000, piece.length)
    }

    @Test
    fun onlyRealCutsAreFaded() {
        val (first, second, third) =
            pieces(EditRange(0.0, 1.0), EditRange(1.0, 2.0), EditRange(3.0, 4.0))

        assertFalse(first.cutBefore || first.cutAfter)
        assertFalse(second.cutBefore)
        assertTrue(second.cutAfter && third.cutBefore)
        assertFalse(third.cutAfter)
        assertTrue(pieces(EditRange(0.0, 1.0), EditRange(1.0, 2.0, 2.0))[0].cutAfter)
    }

    @Test
    fun aClipMovedEarlierIsACutToo() {
        val (first, second) = pieces(EditRange(2.0, 3.0), EditRange(0.0, 1.0))

        assertTrue(first.cutAfter && second.cutBefore)
    }

    @Test
    fun aTrimIsNothingButTheRecordingsOwnPackets() {
        val plan = checkNotNull(plan(EditRange(3.3, 9.1)))

        // One more packet comes first, because the next blends into it.
        assertEquals(listOf(CopiedSound(0, 274, 153)), plan.parts)
        assertEquals((3.3 * 48_000).toLong(), 153 * 1_024 - plan.origin)
        assertEquals((5.8 * 48_000).toLong(), plan.length)
    }

    @Test
    fun aroundACutOnlyTheNearestPacketsAreMade() {
        val plan = checkNotNull(plan(EditRange(0.0, 4.0), EditRange(6.0, 12.0)))

        val (before, cut, after) = plan.parts
        assertTrue(before is CopiedSound && cut is MadeSound && after is CopiedSound)
        assertEquals(2, cut.end - cut.first)
        assertTrue(192_000 in plan.frame(cut.first + 1)..plan.frame(cut.end))
        assertEquals(listOf(cut.first, after.first), plan.joins)
    }

    @Test
    fun everyCopiedPacketSoundsWithinAHundredthOfASecondOfItsPicture() {
        val clips = (0 until 40).map { EditRange(it * 1.4 + 0.0104, it * 1.4 + 0.9771) }
        val timeline = EditTimeline(60.0, clips)
        val pieces = soundPieces(timeline, 48_000)
        val plan = checkNotNull(SoundPlan.of(pieces, 0, PACKETS, FADE))

        var next = 0
        var at = 0L
        val starts = pieces.map { piece -> at.also { at += piece.length } }
        for (part in plan.parts) {
            assertEquals(next, part.first)
            next = part.end
            if (part !is CopiedSound) continue
            for (packet in part.first until part.end) {
                val clip = starts.indexOfLast { it <= maxOf(0, plan.frame(packet) + 512) }
                val recorded = (part.from + packet - part.first) * 1_024L
                val shown = pieces[clip].first + plan.frame(packet) - starts[clip]
                assertTrue("$packet", abs(recorded - shown) <= 513)
                assertEquals(
                    recorded,
                    plan.pieces[clip].first + plan.frame(packet) - starts[clip],
                )
            }
        }
        assertTrue(plan.frame(next) >= plan.length)
        assertEquals(at, plan.length)
    }

    @Test
    fun whatIsMadeHoldsTheRecordingUnchangedWhereItBlendsIntoCopies() {
        val clips = (0 until 40).map { EditRange(it * 1.4 + 0.0104, it * 1.4 + 0.9771) }
        val pieces = soundPieces(EditTimeline(60.0, clips), 48_000)
        val plan = checkNotNull(SoundPlan.of(pieces, 0, PACKETS, FADE))

        val cuts = pieces.runningFold(0L) { at, piece -> at + piece.length }.drop(1).dropLast(1)
        for (join in plan.joins) {
            val blended = plan.frame(join) until plan.frame(join + 1)
            assertTrue(cuts.none { it + FADE > blended.first && it - FADE <= blended.last })
        }
    }

    @Test
    fun aFastClipIsMadeAndItsNeighboursAreCopied() {
        val plan =
            checkNotNull(plan(EditRange(0.0, 4.0), EditRange(4.0, 8.0, 2.0), EditRange(8.0, 12.0)))

        val (before, fast, after) = plan.parts
        assertTrue(before is CopiedSound && fast is MadeSound && after is CopiedSound)
        assertTrue(plan.frame(fast.first) < 4 * 48_000 && plan.frame(fast.end) > 6 * 48_000)
        assertNull(plan(EditRange(0.0, 60.0, 2.0)))
    }

    @Test
    fun aCutThatLeavesNothingOutIsNoCut() {
        val plan = checkNotNull(plan(EditRange(0.0, 4.0), EditRange(4.0, 60.0)))

        assertEquals(1, plan.parts.size)
        assertTrue(plan.parts.single() is CopiedSound)
    }

    @Test
    fun soundThatStopsBeforeThePictureEndsThereToo() {
        val plan = checkNotNull(plan(EditRange(50.0, 60.0), packets = PACKETS - 20))

        assertEquals((PACKETS - 20) * 1_024L - 50 * 48_000, plan.length)
        assertNull(plan(EditRange(59.0, 60.0), packets = PACKETS - 60))
    }

    @Test
    fun soundThatStopsInTheMiddleIsFollowedByMadeSilence() {
        val plan = checkNotNull(plan(EditRange(50.0, 60.0), EditRange(0.0, 5.0), packets = 2_600))

        val (before, made, after) = plan.parts
        assertTrue(before is CopiedSound && made is MadeSound && after is CopiedSound)
        assertEquals(2_599, (before as CopiedSound).from + before.end - before.first)
    }

    @Test
    fun manyShortClipsAreAllMade() {
        assertNull(plan(*Array(20) { EditRange(it * 1.0, it + 0.15) }))
        assertNotNull(plan(*Array(20) { EditRange(it * 1.0, it + 0.5) }))
    }

    @Test
    fun aJoinThatDoesNotBlendIsHeard() {
        val tone = ShortArray(3_072) { (8_000 * kotlin.math.sin(it * 0.06)).toInt().toShort() }
        val late =
            ShortArray(3_072) { (8_000 * kotlin.math.sin((it - 20) * 0.06)).toInt().toShort() }
        val rough = ShortArray(3_072) { (tone[it] + if (it % 2 == 0) 900 else -900).toShort() }
        val silence = ShortArray(3_072)

        assertTrue(SoundPlan.soundsAlike(tone, tone))
        assertTrue(SoundPlan.soundsAlike(tone, rough))
        assertFalse(SoundPlan.soundsAlike(tone, late))
        assertFalse(SoundPlan.soundsAlike(tone, silence))
        assertTrue(SoundPlan.soundsAlike(silence, ShortArray(3_072) { 9 }))
    }

    private fun plan(vararg clips: EditRange, packets: Int = PACKETS) =
        SoundPlan.of(
            soundPieces(EditTimeline.arranged(60.0, clips.toList()), 48_000),
            start = 0,
            packets = packets,
            fade = FADE,
        )

    private companion object {
        const val FADE = 192
        const val PACKETS = 2_813
    }
}
