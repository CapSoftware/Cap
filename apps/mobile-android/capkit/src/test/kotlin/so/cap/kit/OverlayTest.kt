package so.cap.kit

import kotlin.math.min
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
    fun aBubbleStartsWhereItWasSeen() {
        val spot = BubbleLayout.at(OverlaySide.RIGHT, 1480.0, 116.0, phone)
        val placed = BubbleLayout.place(spot, phone)
        assertEquals(1480, placed.y + placed.size / 2)
        assertEquals(1.0, BubbleLayout.at(OverlaySide.LEFT, 5000.0, 116.0, phone).along, 0.0)
        assertEquals(0.0, BubbleLayout.at(OverlaySide.LEFT, 0.0, 116.0, phone).along, 0.0)
    }

    @Test
    fun aBubbleWaitsAboveTheDialWhileCapIsInFront() {
        val above = OverlayBounds(0, 0, 1080, 632)
        val spot = BubbleSpot(OverlaySide.RIGHT, 1.0, 100.0)
        assertEquals(
            OverlayPlacement(1080 - 24 - 200, 124, 200),
            BubbleLayout.rest(spot, phone, above),
        )
        assertEquals(24, BubbleLayout.rest(spot.copy(side = OverlaySide.LEFT), phone, above).x)
    }

    @Test
    fun aBubbleTooBigForTheRoomAboveTheDialShrinksToFitIt() {
        val above = OverlayBounds(0, 0, 1080, 320)
        val waiting = BubbleLayout.rest(BubbleSpot(OverlaySide.RIGHT, 1.0, 200.0), phone, above)
        assertEquals(OverlayBounds(1080 - 24 - 172, 124, 1080 - 24, 296), waiting.bounds)
    }

    @Test
    fun aBubbleBesideTheDialKeepsToItsHalfOnEitherSide() {
        val beside = OverlayBounds(600, 0, 1080, 900)
        val spot = BubbleSpot(OverlaySide.LEFT, 0.5, 100.0)
        assertEquals(624, BubbleLayout.rest(spot, phone, beside).x)
    }

    @Test
    fun aBubbleLetGoSettlesInTheNearestCorner() {
        assertEquals(
            BubbleSpot(OverlaySide.LEFT, 0.0, 100.0),
            BubbleLayout.land(300.0, 700.0, 200.0, 0.0, 0.0, phone),
        )
        assertEquals(
            BubbleSpot(OverlaySide.RIGHT, 1.0, 100.0),
            BubbleLayout.land(500.0, 1500.0, 200.0, 0.0, 0.0, phone),
        )
    }

    @Test
    fun aThrownBubbleGoesWhereItWasThrownNotWhereItWasLetGo() {
        assertEquals(
            BubbleSpot(OverlaySide.LEFT, 0.0, 100.0),
            BubbleLayout.land(800.0, 1500.0, 200.0, -2_500.0, -3_000.0, phone),
        )
    }

    @Test
    fun aDoubleTapGoesBetweenTheTwoSizes() {
        val large = BubbleLayout.step(BubbleSpot.DEFAULT, phone)
        assertEquals(BubbleSpot.LARGE, large.size, 0.0)
        assertEquals(BubbleSpot.DEFAULT, BubbleLayout.step(large, phone))
    }

    @Test
    fun aThrownDialGlidesAlongItsEdgeAndCrossesOnlyWhenThrownAcross() {
        val gentle = DockLayout.land(900.0, 1000.0, 112, 0.0, 1_000.0, phone)
        assertEquals(OverlaySide.RIGHT, gentle.side)
        assertTrue(DockLayout.place(gentle, 112, phone).y in 1270..1290)
        assertEquals(
            OverlaySide.LEFT,
            DockLayout.land(900.0, 1000.0, 112, -3_000.0, 0.0, phone).side,
        )
    }

    @Test
    fun aDialThrownPastTheEndStopsInsideTheArea() {
        assertEquals(1.0, DockLayout.land(900.0, 2_000.0, 112, 0.0, 9_000.0, phone).along, 0.0)
        assertEquals(0.0, DockLayout.land(900.0, 200.0, 112, 0.0, -9_000.0, phone).along, 0.0)
    }

    @Test
    fun aDialNobodyMovedLeavesTheCameraItsCornerEitherWayUp() {
        for (area in
            listOf(
                OverlayArea(0, 136, 1080, 2361, 2.625),
                OverlayArea(136, 74, 2424, 1017, 2.625),
            )) {
            val dial = DockLayout.place(DockSpot.DEFAULT, 147, area).bounds
            val camera = BubbleLayout.place(BubbleSpot.DEFAULT, area)
            assertEquals(camera, OverlayRoom.giveWay(camera, area, dial))
        }
    }

    @Test
    fun aDialNobodyMovedStandsBelowTheMiddleOfATallScreen() {
        assertTrue(DockLayout.place(DockSpot.DEFAULT, 112, phone).y > 1_200)
    }

    @Test
    fun placingAndLandingAgainGivesTheSameDial() {
        val placed = DockLayout.place(DockSpot(OverlaySide.LEFT, 0.4), 112, phone)
        val again = DockLayout.land(placed.x.toDouble(), placed.y.toDouble(), 112, 0.0, 0.0, phone)
        assertEquals(placed, DockLayout.place(again, 112, phone))
    }

    @Test
    fun theCameraMovesOffTheControlsByTheShortestWay() {
        val wanted = BubbleLayout.place(BubbleSpot(OverlaySide.RIGHT, 1.0, 116.0), phone)
        val dial = DockLayout.place(DockSpot(OverlaySide.RIGHT, 0.95), 112, phone).bounds
        val moved = OverlayRoom.giveWay(wanted, phone, dial)

        assertTrue(wanted.bounds.touches(dial, 0))
        assertEquals(OverlayPlacement(dial.left - 16 - 232, wanted.y, 232), moved)
    }

    @Test
    fun theCameraGoesAboveAPaletteThatIsWiderThanWhatIsLeft() {
        val palette = OverlayBounds(380, 1_700, 1_068, 2_016)
        val wanted = BubbleLayout.place(BubbleSpot(OverlaySide.RIGHT, 1.0, 116.0), phone)
        val moved = OverlayRoom.giveWay(wanted.copy(y = 1_800), phone, palette)

        assertEquals(OverlayPlacement(wanted.x, 2_016 + 16, 232), moved.copy(y = 2_032))
        assertFalse(moved.bounds.touches(palette, 15))
    }

    @Test
    fun theCameraStaysWhereItIsWhenNothingWantsItsPlace() {
        val wanted = BubbleLayout.place(BubbleSpot(OverlaySide.LEFT, 1.0, 116.0), phone)
        val dial = DockLayout.place(DockSpot(OverlaySide.RIGHT, 1.0), 112, phone).bounds
        assertEquals(wanted, OverlayRoom.giveWay(wanted, phone, dial))
        assertEquals(wanted, OverlayRoom.giveWay(wanted, phone, null))
    }

    @Test
    fun theCameraGetsSmallerOnlyWhereNoSideHasRoom() {
        val typing = OverlayArea(0, 100, 720, 700, 2.0)
        val palette = OverlayBounds(20, 280, 708, 596)
        val wanted = BubbleLayout.place(BubbleSpot(OverlaySide.RIGHT, 1.0, 116.0), typing)
        val moved = OverlayRoom.giveWay(wanted, typing, palette)

        assertEquals(280 - 16 - 124, moved.size)
        assertFalse(moved.bounds.touches(palette, 15))
    }

    @Test
    fun noCornerOfThePhoneLeavesTheCameraUnderTheControls() {
        val turned = OverlayArea(100, 48, 2_300, 1_032, 2.0)
        val typing = phone.copy(floor = 1_500)
        for (area in listOf(phone, turned, typing)) {
            for (side in OverlaySide.entries) for (along in 0..10) {
                val dial = DockLayout.place(DockSpot(side, along / 10.0), 112, area)
                for (size in listOf(112 to 112, 688 to 112, 688 to 408)) {
                    val (wide, tall) = size
                    val top = min(dial.y, area.floor - 12 - tall)
                    val left = if (side == OverlaySide.LEFT) dial.x else dial.x + 112 - wide
                    val controls = OverlayBounds(left, top, left + wide, top + tall)
                    for (corner in OverlaySide.entries) for (end in listOf(0.0, 1.0)) {
                        val wanted = BubbleLayout.place(BubbleSpot(corner, end, 116.0), area)
                        val moved = OverlayRoom.giveWay(wanted, area, controls)
                        val where = "$area $controls $wanted $moved"
                        assertFalse(where, moved.bounds.touches(controls, 15))
                        assertTrue(where, moved.y >= area.top && moved.bounds.bottom <= area.floor)
                        assertTrue(where, moved.x >= area.left && moved.bounds.right <= area.right)
                        assertEquals(where, 232, moved.size)
                    }
                }
            }
        }
    }

    @Test
    fun aMessageSitsInTheMiddleWhenNothingIsThere() {
        assertEquals(
            OverlayBounds(340, 2_260 - 96, 740, 2_260),
            OverlayRoom.message(listOf(OverlaySize(400, 96)), phone, emptyList()),
        )
    }

    @Test
    fun aMessageGoesBesideTheCameraAndInTwoLinesWhereOneIsTooLong() {
        val camera = BubbleLayout.place(BubbleSpot(OverlaySide.RIGHT, 1.0, 116.0), phone).bounds
        val placed =
            OverlayRoom.message(
                listOf(OverlaySize(900, 96), OverlaySize(600, 124)),
                phone,
                listOf(camera),
            )
        assertEquals(600, placed.right - placed.left)
        assertEquals(2_260, placed.bottom)
        assertEquals((24 + camera.left - 16) / 2, (placed.left + placed.right) / 2)
    }

    @Test
    fun aMessageGoesAboveACameraThatLeavesNoRoomBesideIt() {
        val camera = BubbleLayout.place(BubbleSpot(OverlaySide.RIGHT, 1.0, 220.0), phone).bounds
        val placed = OverlayRoom.message(listOf(OverlaySize(700, 96)), phone, listOf(camera))
        assertEquals(camera.top - 16, placed.bottom)
        assertEquals(190, placed.left)
    }

    @Test
    fun aKeyboardTakesTheBottomOfTheAreaAndTheDialComesUp() {
        val typing = phone.copy(bottom = 1_400)
        val placed = DockLayout.place(DockSpot(OverlaySide.RIGHT, 1.0), 112, typing)
        assertEquals(1_400 - 12 - 112, placed.y)
    }

    @Test
    fun theCardOpensUpOnlyWhereItWouldNotFitBelow() {
        assertFalse(DockLayout.opensUp(1_000, 112, 260, phone))
        assertTrue(DockLayout.opensUp(2_150, 112, 260, phone))
        assertFalse(DockLayout.opensUp(120, 112, 260, phone.copy(bottom = 300)))
    }

    @Test
    fun aTurnedScreenKeepsTheSideAndTheShareOfTheHeight() {
        val spot = BubbleSpot(OverlaySide.RIGHT, 0.5, 100.0)
        val placed = BubbleLayout.place(spot, landscape)
        assertEquals(OverlayPlacement(2300 - 24 - 200, 24 + (1080 - 48 - 200) / 2, 200), placed)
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

    @Test
    fun theKeyboardLiftsOnlyWhatItWouldCover() {
        val open = OverlayArea(0, 100, 1080, 2300, 2.0, floor = 1500)
        val shut = open.copy(floor = 2300)
        val high = DockSpot(OverlaySide.RIGHT, 0.3)

        assertEquals(DockLayout.place(high, 112, shut), DockLayout.place(high, 112, open))
        assertEquals(
            1500 - 12 - 112,
            DockLayout.place(DockSpot(OverlaySide.RIGHT, 1.0), 112, open).y,
        )
        val bubble = BubbleLayout.place(BubbleSpot(OverlaySide.LEFT, 1.0, 116.0), open)
        assertEquals(1500 - 24, bubble.y + bubble.size)
    }
}
