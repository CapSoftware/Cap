package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CapInPictureTest {
    private val corner = PictureArea(0.8, 0.4, 1.0, 0.5)
    private val card = PictureArea(0.1, 0.4, 1.0, 0.7)

    private fun recorded(duration: Double, log: CapInPictureLog.() -> Unit) =
        CapInPictureLog().apply(log).sofar().within(duration)

    @Test
    fun theCoverIsTheFirstMomentAfterCapWasLeft() {
        val cap =
            recorded(10.0) {
                screen(true, 0.0)
                screen(false, 1.4)
            }

        assertEquals(1.4, cap.cover(10.0), 0.0)
    }

    @Test
    fun aRecordingThatNeverShowsCapIsCoveredByItsStart() {
        assertEquals(0.0, recorded(10.0) { screen(false, 0.0) }.cover(10.0), 0.0)
    }

    @Test
    fun aRecordingThatNeverLeavesCapIsCoveredByItsStart() {
        assertEquals(0.0, recorded(10.0) { screen(true, 0.0) }.cover(10.0), 0.0)
    }

    @Test
    fun aGlanceAtAnotherAppIsTooShortForACover() {
        val cap =
            recorded(10.0) {
                screen(true, 0.0)
                screen(false, 1.0)
                screen(true, 1.2)
                screen(false, 4.0)
            }

        assertEquals(4.0, cap.cover(10.0), 0.0)
    }

    @Test
    fun aRecordingBegunInAnotherAppIsCoveredByItsStartEvenIfCapOpensLater() {
        val cap =
            recorded(10.0) {
                screen(false, 0.0)
                screen(true, 6.0)
            }

        assertEquals(0.0, cap.cover(10.0), 0.0)
    }

    @Test
    fun closingIsWhenTheCardWithStopOpened() {
        val cap =
            recorded(10.0) {
                controls(corner, open = false, at = 0.0)
                controls(card, open = true, at = 3.0)
                controls(corner, open = false, at = 4.0)
                controls(card, open = true, at = 8.8)
                controls(null, open = false, at = 9.9)
            }

        assertEquals(8.8, checkNotNull(cap.closing(10.0)), 0.0)
    }

    @Test
    fun closingIsWhenCapCameBackToTheFront() {
        val cap =
            recorded(10.0) {
                screen(true, 0.0)
                screen(false, 1.0)
                screen(true, 8.0)
            }

        assertEquals(8.0, checkNotNull(cap.closing(10.0)), 0.0)
    }

    @Test
    fun aRecordingStoppedFromOutsideHasNoClosing() {
        val cap =
            recorded(10.0) {
                screen(true, 0.0)
                screen(false, 1.0)
                controls(card, open = true, at = 3.0)
                controls(corner, open = false, at = 4.0)
            }

        assertNull(cap.closing(10.0))
        assertNull(recorded(10.0) { screen(true, 0.0) }.closing(10.0))
    }

    @Test
    fun onlyTheControlsAreCapsInARecordingOfCapItself() {
        val away =
            recorded(10.0) {
                screen(true, 0.0)
                screen(false, 2.0)
                controls(corner, open = false, at = 0.0)
            }
        val inside =
            recorded(10.0) {
                screen(true, 0.0)
                controls(corner, open = false, at = 0.0)
            }

        assertEquals(listOf(PictureArea.WHOLE), away.covered(1.0, 1.2, 10.0))
        assertEquals(listOf(corner), away.covered(5.0, 5.2, 10.0))
        assertEquals(listOf(corner), inside.covered(1.0, 1.2, 10.0))
    }

    @Test
    fun whatIsStillGoingOnLastsUntilTheRecordingEnds() {
        val log = CapInPictureLog()
        log.screen(true, 0.0)
        log.screen(false, 1.0)
        log.screen(true, 4.0)

        assertTrue(log.showsCap(9.0))
        assertFalse(log.showsCap(2.0))
        assertEquals(
            listOf(EditRange(0.0, 1.0), EditRange(4.0, 6.0)),
            log.sofar().within(6.0).screens,
        )
    }

    @Test
    fun controlsOnATurnedPhoneAreWhereThePictureShowsThem() {
        val area =
            PictureArea.of(OverlayBounds(0, 0, 2000, 1000), 2000, 1000, StudioTrack(500, 1000))

        assertEquals(PictureArea(0.0, 0.375, 1.0, 0.625), area)
    }

    @Test
    fun thePictureComesFromTheFirstPieceWithoutCap() {
        val late = PictureChoice()
        assertEquals(
            listOf(true, true, false, true, false),
            listOf(0.0 to true, 2.0 to true, 4.0 to true, 6.0 to false, 8.0 to false).map {
                late.takes(it.first, it.second)
            },
        )
        val early = PictureChoice()
        assertEquals(
            listOf(true, true, false),
            listOf(0.0 to false, 2.0 to false, 4.0 to false).map {
                early.takes(it.first, it.second)
            },
        )
        val left = PictureChoice()
        assertEquals(
            listOf(true, true, false),
            listOf(0.0 to true, 2.0 to false, 3.0 to true).map { left.takes(it.first, it.second) },
        )
    }
}
