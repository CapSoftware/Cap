package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ExportPlanTest {
    private fun samples(seconds: List<Double>, group: Int = 60) =
        SampleTimes(
            LongArray(seconds.size) { Math.round(seconds[it] * 1_000_000) },
            BooleanArray(seconds.size) { it % group == 0 },
        )

    private fun steady(seconds: Double, rate: Int = 30, group: Int = 60) =
        samples(List((seconds * rate).toInt()) { it.toDouble() / rate }, group)

    private fun plan(screen: SampleTimes, vararg clips: EditRange) =
        ExportPlan(EditTimeline(10.0, clips.toList()), screen)

    private fun List<ExportFrame>.seconds() = map { it.outputUs / 1_000_000.0 }

    private fun assertRising(frames: List<ExportFrame>) {
        frames.zipWithNext { a, b -> assertTrue("$a then $b", b.outputUs - a.outputUs >= 12) }
    }

    @Test
    fun anUneditedRecordingDrawsEverySampleOnceAtItsOwnTime() {
        val screen = samples(listOf(0.0, 0.1, 1.4, 1.5, 6.0))
        val frames = plan(screen, EditRange(0.0, 10.0)).frames()
        assertEquals(listOf(0.0, 0.1, 1.4, 1.5, 6.0), frames.seconds())
        assertEquals(listOf(0, 1, 2, 3, 4), frames.map { it.screen })
    }

    @Test
    fun aClipOpensOnThePictureThatWasOnScreen() {
        val screen = samples(listOf(0.0, 1.0, 5.0))
        val frames = plan(screen, EditRange(2.0, 6.0), EditRange(7.0, 8.0)).frames()
        assertEquals(listOf(0.0, 3.0, 4.0), frames.seconds())
        assertEquals(listOf(1, 2, 2), frames.map { it.screen })
    }

    @Test
    fun aPictureAMomentAfterTheCutOpensTheClipAndOneAMomentBeforeItsEndIsLeftOut() {
        val screen = samples(listOf(0.0, 2.001, 4.0, 5.998))
        val frames = plan(screen, EditRange(2.0, 6.0)).frames()
        assertEquals(listOf(1, 2), frames.map { it.screen })
        assertEquals(0L, frames.first().outputUs)
    }

    @Test
    fun aFastClipKeepsAnEvenThirtyPicturesASecond() {
        val frames = plan(steady(10.0), EditRange(0.0, 10.0, 4.0)).frames()
        assertEquals(75, frames.size)
        assertEquals((0 until 75).map { it * 4 }, frames.map { it.screen })
        assertRising(frames)
    }

    @Test
    fun aFastClipShowsAChangeThatIsFollowedByAStillScreen() {
        val screen = samples(listOf(0.0, 0.9, 1.0, 1.01, 1.02, 5.0))
        val frames = plan(screen, EditRange(0.0, 10.0, 4.0)).frames()
        assertEquals(listOf(0, 4, 5), frames.map { it.screen }.filter { it != 1 && it != 3 })
        assertEquals(0.255, frames.first { it.screen == 4 }.outputUs / 1e6, 1e-6)
    }

    @Test
    fun aSlowClipSpreadsItsPicturesOut() {
        val frames = plan(steady(10.0), EditRange(1.0, 2.0, 0.5)).frames()
        assertEquals(30, frames.size)
        assertEquals(1 / 15.0, frames[1].outputUs / 1e6, 1e-5)
        assertEquals(1 + 1 / 30.0, frames[1].source, 1e-5)
    }

    @Test
    fun captionsChangeInsideAStillScreenButNotJustBeforeTheNextPicture() {
        val screen = samples(listOf(0.0, 2.0))
        val frames = plan(screen, EditRange(0.0, 4.0)).frames(cues = listOf(0.5, 1.2, 1.995, 3.0))
        assertEquals(listOf(0.0, 0.5, 1.2, 2.0, 3.0), frames.seconds())
        assertEquals(listOf(0, 0, 0, 1, 1), frames.map { it.screen })
        assertRising(frames)
    }

    @Test
    fun aZoomOverAStillScreenMovesSmoothlyAndEndsSettled() {
        val zoom = ZoomSegment(1.0, 5.0)
        val frames = plan(samples(listOf(0.0)), EditRange(0.0, 10.0)).frames(zooms = listOf(zoom))
        assertRising(frames)
        val ramp = frames.seconds().filter { it in 1.0..1.6 }
        assertTrue("$ramp", ramp.size in 17..19)
        ramp.zipWithNext { a, b -> assertEquals(1.0 / 30, b - a, 0.001) }
        val settled = frames.seconds().last { it < 3 }
        assertEquals(StudioLayout.zoom(listOf(zoom), 2.0), StudioLayout.zoom(listOf(zoom), settled))
        assertTrue(frames.seconds().none { it in 1.8..4.3 })
        assertTrue("${frames.size}", frames.size < 45)
    }

    @Test
    fun theCameraKeepsMovingOverAStillScreen() {
        val camera = CameraTimes(steady(3.0), offset = 0.05, duration = 3.0)
        val frames = plan(samples(listOf(0.0)), EditRange(0.0, 10.0)).frames(camera)
        assertRising(frames)
        assertEquals(0, frames.first().camera)
        assertEquals(
            (1 until 90).toList(),
            frames.drop(1).mapNotNull { it.camera }.filter { it > 0 },
        )
        assertTrue(frames.size in 90..91)
    }

    @Test
    fun theCameraIsHeldBrieflyBeforeItStartsAndGoneWhenItEnds() {
        val camera = CameraTimes(steady(3.0), offset = 1.0, duration = 3.0)
        assertNull(camera.showing(0.85))
        assertEquals(0, camera.showing(0.95))
        assertEquals(30, camera.showing(2.0))
        assertEquals(89, camera.showing(3.99))
        assertNull(camera.showing(4.0))
        assertNull(CameraTimes(steady(0.0), 0.0, null).showing(1.0))
    }

    @Test
    fun aCameraThatOpenedBeforeTheScreenSkipsAheadAndLeavesEarly() {
        val camera = CameraTimes(steady(2.0), offset = -0.3, duration = 2.0)

        assertEquals(9, camera.showing(0.0))
        assertNotNull(camera.showing(1.6))
        assertNull(camera.showing(1.7))
    }

    @Test
    fun aClipThatEndsBeforeTheCameraOpensNeverShowsIt() {
        val camera = CameraTimes(steady(2.0), offset = 0.35, duration = 2.0)
        val frames =
            plan(steady(3.0), EditRange(0.0, 0.3), EditRange(1.0, 2.0)).frames(camera = camera)

        assertTrue(frames.filter { it.source < 0.3 }.all { it.camera == null })
        assertTrue(frames.filter { it.source >= 1.0 }.all { it.camera != null })
    }

    @Test
    fun theCameraFollowsAFastClip() {
        val camera = CameraTimes(steady(10.0), offset = 0.0, duration = 10.0)
        val frames = plan(steady(10.0), EditRange(2.0, 6.0, 2.0)).frames(camera)
        frames.forEach { assertEquals(it.screen, it.camera) }
        assertEquals(60, frames.first().screen)
    }

    private fun ExportPart.samples(): List<Int> =
        when (this) {
            is DrawnPictures -> frames.map { it.screen }
            is CopiedSamples -> (first until end).toList()
        }

    private fun List<ExportPart>.copied() =
        filterIsInstance<CopiedSamples>().flatMap { it.samples() }

    @Test
    fun trimsDrawOnlyUpToTheNextGroup() {
        val (whole, opening, rest) =
            plan(steady(10.0), EditRange(0.0, 3.0), EditRange(5.0, 10.0)).parts()
        assertEquals((0 until 90).toList(), (whole as CopiedSamples).samples())
        assertEquals((150 until 180).toList(), (opening as DrawnPictures).samples())
        assertEquals(3_000_000L, opening.frames.first().outputUs)
        assertEquals((180 until 300).toList(), (rest as CopiedSamples).samples())
        assertEquals(4_000_000L, rest.outputUs(6_000_000L))
    }

    @Test
    fun aGroupAlreadyOnScreenIsCopiedFromTheStartOfTheClip() {
        val part = plan(samples(listOf(0.0, 4.0), group = 1), EditRange(1.0, 6.0)).parts().single()
        assertEquals(0L, (part as CopiedSamples).outputUs(0L))
        assertEquals(3_000_000L, part.outputUs(4_000_000L))
    }

    @Test
    fun clipsWithoutAGroupAreDrawnInOneGo() {
        val parts = plan(steady(10.0), EditRange(2.5, 3.5), EditRange(6.5, 7.0)).parts()
        assertEquals((75 until 105).toList() + (195 until 210), parts.single().samples())
        assertTrue(parts.single() is DrawnPictures)
    }

    @Test
    fun aZoomIsDrawnFromItsFirstPictureToTheNextGroupAfterIt() {
        val zoom = ZoomSegment(3.0, 5.0)
        val zooms = listOf(zoom)
        val parts =
            plan(steady(10.0), EditRange(0.0, 10.0)).parts(zooms) {
                StudioLayout.zoom(zooms, it.outputUs / 1e6).scale > 1
            }
        assertEquals(3, parts.size)
        assertEquals((0..90).toList(), parts[0].samples())
        assertEquals((91 until 180).toList(), parts[1].samples())
        assertEquals((180 until 300).toList(), parts[2].samples())
    }

    @Test
    fun aZoomInsideAStillScreenTakesTheWholeStillWithIt() {
        val zooms = listOf(ZoomSegment(3.0, 5.0))
        val screen = samples(listOf(0.0, 1.0, 7.0), group = 1)
        val parts =
            plan(screen, EditRange(0.0, 10.0)).parts(zooms) {
                StudioLayout.zoom(zooms, it.outputUs / 1e6).scale > 1
            }
        assertEquals(listOf(0, 2), parts.copied())
        val drawn = parts[1] as DrawnPictures
        assertEquals(1_000_000L, drawn.frames.first().outputUs)
        assertTrue(drawn.frames.all { it.screen == 1 })
        assertTrue("${drawn.frames.size}", drawn.frames.size > 30)
    }

    @Test
    fun aPictureThatChangesIsNeverCopiedEvenWhenTheClipIsTooFastToDrawIt() {
        val screen = steady(10.0, rate = 60, group = 30)
        for (speed in listOf(1.0, 1.7, 4.0)) for (changing in 0 until 120) {
            val parts = plan(screen, EditRange(0.0, 10.0, speed)).parts { it.screen == changing }
            assertFalse("$speed: $changing", changing in parts.copied())
            assertTrue("$speed: $changing", parts.copied().size >= 600 - 60)
        }
    }

    @Test
    fun copiesStayAtRatesThatPlayEverywhere() {
        assertTrue(plan(steady(10.0), EditRange(0.0, 10.0, 2.0)).copiesPlayWell())
        assertTrue(plan(steady(10.0, rate = 60), EditRange(0.0, 10.0)).copiesPlayWell())
        assertFalse(plan(steady(10.0), EditRange(0.0, 10.0, 4.0)).copiesPlayWell())
    }
}
