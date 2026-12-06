package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class OverlayTest {
    private val phone = OverlayArea(0, 100, 1080, 2300, 2.0)
    private val landscape = OverlayArea(100, 0, 2300, 1080, 2.0)

    @Test
    fun aBubbleOnTheRightSitsAMarginInFromTheEdge() {
        val placed = BubbleLayout.place(BubbleSpot(OverlaySide.RIGHT, 0.0, 100.0), phone)
        assertEquals(OverlayPlacement(1080 - 24 - 200, 124, 200), placed)
    }

    @Test
    fun aBubbleOnTheLeftAtTheBottomStaysInsideTheArea() {
        val placed = BubbleLayout.place(BubbleSpot(OverlaySide.LEFT, 1.0, 100.0), phone)
        assertEquals(OverlayPlacement(24, 2300 - 24 - 200, 200), placed)
    }

    @Test
    fun aDroppedBubbleSnapsToTheNearerEdge() {
        assertEquals(
            BubbleSpot(OverlaySide.LEFT, 0.5, 100.0),
            BubbleLayout.snap(300, 1100, 200, phone),
        )
        assertEquals(
            BubbleSpot(OverlaySide.RIGHT, 0.5, 100.0),
            BubbleLayout.snap(500, 1100, 200, phone),
        )
    }

    @Test
    fun aBubbleDraggedPastTheTopOrBottomIsHeldInside() {
        assertEquals(0.0, BubbleLayout.snap(800, -400, 200, phone).along, 0.0)
        assertEquals(1.0, BubbleLayout.snap(800, 5000, 200, phone).along, 0.0)
    }

    @Test
    fun snappingAndPlacingAgainGivesTheSamePlace() {
        val spot = BubbleLayout.snap(900, 1400, 200, phone)
        val placed = BubbleLayout.place(spot, phone)
        assertEquals(BubbleLayout.snap(placed.x, placed.y, placed.size, phone), spot)
        assertEquals(1400, placed.y)
    }

    @Test
    fun aTurnedScreenKeepsTheSideAndTheShareOfTheHeight() {
        val spot = BubbleSpot(OverlaySide.RIGHT, 0.5, 100.0)
        val placed = BubbleLayout.place(spot, landscape)
        assertEquals(OverlayPlacement(2300 - 24 - 200, 24 + (1080 - 48 - 200) / 2, 200), placed)
        assertEquals(spot, BubbleLayout.snap(placed.x, placed.y, placed.size, landscape))
    }

    @Test
    fun aBubbleTooBigForASmallScreenShrinksToFit() {
        val cover = OverlayArea(0, 0, 400, 600, 2.0)
        val placed = BubbleLayout.place(BubbleSpot(OverlaySide.LEFT, 0.5, 220.0), cover)
        assertEquals(176, placed.size)
        assertTrue(placed.x >= 0 && placed.x + placed.size <= 400)
        assertTrue(placed.y >= 0 && placed.y + placed.size <= 600)
    }

    @Test
    fun resizingIsHeldBetweenTheSmallestAndLargestBubble() {
        val spot = BubbleSpot(OverlaySide.LEFT, 0.3, 100.0)
        assertEquals(150.0, BubbleLayout.resize(spot, 1.5, phone).size, 0.0)
        assertEquals(BubbleSpot.MIN_SIZE, BubbleLayout.resize(spot, 0.1, phone).size, 0.0)
        assertEquals(BubbleSpot.MAX_SIZE, BubbleLayout.resize(spot, 9.0, phone).size, 0.0)
        assertEquals(0.3, BubbleLayout.resize(spot, 1.5, phone).along, 0.0)
    }

    @Test
    fun theControlsSitBesideTheBubbleTowardsTheMiddle() {
        val right = BubbleLayout.place(BubbleSpot(OverlaySide.RIGHT, 0.5, 100.0), phone)
        val spot = BubbleSpot(OverlaySide.RIGHT, 0.5, 100.0)
        assertEquals(
            right.x - 16 - 300 to right.y + (200 - 96) / 2,
            BubbleLayout.controls(right, spot, 300, 96, phone),
        )
        val leftSpot = BubbleSpot(OverlaySide.LEFT, 0.5, 100.0)
        val left = BubbleLayout.place(leftSpot, phone)
        assertEquals(
            left.x + left.size + 16 to left.y + (200 - 96) / 2,
            BubbleLayout.controls(left, leftSpot, 300, 96, phone),
        )
    }

    @Test
    fun withoutABubbleTheControlsHugTheEdge() {
        val spot = BubbleSpot(OverlaySide.LEFT, 1.0, 100.0)
        assertEquals(0 to 2300 - 24 - 96, BubbleLayout.controls(null, spot, 48, 96, phone))
        val right = spot.copy(side = OverlaySide.RIGHT, along = 0.0)
        assertEquals(1080 - 48 to 124, BubbleLayout.controls(null, right, 48, 96, phone))
    }

    @Test
    fun controlsThatWouldLeaveTheScreenAreHeldInside() {
        val cover = OverlayArea(0, 0, 400, 600, 2.0)
        val spot = BubbleSpot(OverlaySide.RIGHT, 0.5, 100.0)
        val bubble = BubbleLayout.place(spot, cover)
        val (x, _) = BubbleLayout.controls(bubble, spot, 300, 96, cover)
        assertEquals(0, x)
    }

    @Test
    fun aGrantedPermissionRecordsWithTheOverlay() {
        assertEquals(OverlayStep.Record(true), OverlayPermissionFlow(false).start(true))
        assertEquals(OverlayStep.Record(true), OverlayPermissionFlow(true).start(true))
    }

    @Test
    fun aMissingPermissionIsExplainedBeforeSettingsOpen() {
        val flow = OverlayPermissionFlow(declined = false)
        assertEquals(OverlayStep.Explain, flow.start(false))
        assertEquals(OverlayStep.OpenSettings, flow.allow())
        assertEquals(OverlayStep.Record(true), flow.returned(true))
    }

    @Test
    fun comingBackFromSettingsWithoutItRecordsAsBefore() {
        val flow = OverlayPermissionFlow(declined = false)
        flow.start(false)
        flow.allow()
        assertEquals(OverlayStep.Record(false), flow.returned(false))
        assertNull(flow.returned(true))
    }

    @Test
    fun notNowRecordsWithoutTheOverlay() {
        val flow = OverlayPermissionFlow(declined = false)
        flow.start(false)
        assertEquals(OverlayStep.Record(false), flow.notNow())
        assertNull(flow.returned(true))
    }

    @Test
    fun aResumeThatIsNotFromSettingsIsIgnored() {
        val flow = OverlayPermissionFlow(declined = false)
        assertNull(flow.returned(true))
        flow.start(false)
        assertNull(flow.returned(false))
    }

    @Test
    fun onceDeclinedARecordingStartsWithoutAsking() {
        assertEquals(OverlayStep.Record(false), OverlayPermissionFlow(true).start(false))
    }

    @Test
    fun aPauseStopsTheClockAndMovesTheStartOn() {
        val clock = RecordingClock(10_000)
        assertEquals(4_000L, clock.elapsed(14_000))
        assertTrue(clock.pause(14_000))
        assertTrue(clock.isPaused)
        assertEquals(4_000L, clock.elapsed(50_000))
        assertFalse(clock.pause(50_000))
        assertTrue(clock.resume(54_000))
        assertFalse(clock.isPaused)
        assertEquals(50_000L, clock.startedAt)
        assertEquals(5_000L, clock.elapsed(55_000))
        assertFalse(clock.resume(56_000))
    }

    @Test
    fun onAndroid10TheAreaStartsBelowA24DpStatusBar() {
        val area = BubbleLayout.legacyArea(1080, 2148, 0, 0, statusBar = 66, density = 2.75)
        assertEquals(OverlayArea(0, 66, 1080, 2148, 2.75), area)
    }

    @Test
    fun onAndroid10ATallerCutoutPushesTheTopDownAndTheBottomStaysAtTheNavigationBar() {
        val area = BubbleLayout.legacyArea(1080, 2028, 0, 120, statusBar = 66, density = 2.75)
        assertEquals(OverlayArea(0, 120, 1080, 2148, 2.75), area)
    }

    @Test
    fun onAndroid10ACutoutOnTheLeftInLandscapeIsLeftOut() {
        val area = BubbleLayout.legacyArea(2028, 1080, 120, 0, statusBar = 66, density = 2.75)
        assertEquals(OverlayArea(120, 66, 2148, 1080, 2.75), area)
    }
}
