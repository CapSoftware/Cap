package so.cap.mobile.features.auth

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.sin
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class HeroSceneTest {
    private val frames = (0..(HeroScene.DURATION * 60).toInt()).map { HeroScene.at(it / 60f) }

    @Test
    fun startsAtNoughtAndRestsOnTheLinkAndItsReply() {
        assertEquals(HeroScene(0f, 0f, 0f, 0f, 0f), frames.first())
        val rest = HeroScene.at(HeroScene.DURATION + 60f)
        assertEquals(HeroScene.LENGTH, rest.recorded, 0.001f)
        assertEquals(HeroScene.REPLY_AT, rest.hand, 0.001f)
        assertEquals(1f, rest.straight, 0.001f)
        assertEquals(1f, rest.link, 0.001f)
        assertEquals(1f, rest.reply, 0.001f)
    }

    @Test
    fun nothingJumpsFromOneFrameToTheNext() {
        frames.zipWithNext { before, after ->
            assertTrue(abs(after.recorded - before.recorded) < 1f)
            assertTrue(abs(after.hand - before.hand) < 1f)
            assertTrue(abs(after.straight - before.straight) < 0.04f)
            assertTrue(abs(after.link - before.link) < 0.09f)
            assertTrue(abs(after.reply - before.reply) < 0.13f)
        }
    }

    @Test
    fun theHandNeverLeavesWhatWasRecorded() {
        for (frame in frames) {
            assertTrue(frame.toString(), frame.hand > -0.01f)
            assertTrue(frame.toString(), frame.hand <= frame.recorded + 0.01f)
        }
    }

    @Test
    fun theArcStartsOnTheDialAndStretchesEvenlyIntoTheRuler() {
        val arc = UnrollingArc(100f, 100f, 80f, rulerY = 120f, rulerLength = 240f)
        for (second in 0..20) {
            arc.moveTo(second.toFloat(), 0f)
            val angle = second * 6f * PI.toFloat() / 180f
            assertEquals(100f + 80f * sin(angle), arc.x, 0.01f)
            assertEquals(100f - 80f * cos(angle), arc.y, 0.01f)
            assertEquals(angle, arc.angle, 0.001f)
            arc.moveTo(second.toFloat(), 1f)
            assertEquals(120f, arc.y, 0.001f)
            assertEquals(100f + (second / 20f - 0.5f) * 240f, arc.x, 0.01f)
        }
        assertEquals(80f * DIAL_SWEEP, arc.length(0f), 0.001f)
        assertEquals(240f, arc.length(1f), 0.001f)
        for (step in 0..10) {
            arc.moveTo(0f, step / 10f)
            var x = arc.x
            var y = arc.y
            var length = 0f
            for (part in 1..200) {
                arc.moveTo(part / 10f, step / 10f)
                length += hypot(arc.x - x, arc.y - y)
                x = arc.x
                y = arc.y
            }
            assertEquals(arc.length(step / 10f), length, 0.05f)
        }
    }
}
