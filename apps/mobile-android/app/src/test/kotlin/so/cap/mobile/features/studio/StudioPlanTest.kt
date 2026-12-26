package so.cap.mobile.features.studio

import androidx.compose.ui.geometry.Size
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.StudioSize

class StudioPlanTest {
    private fun plan(
        width: Dp,
        height: Dp,
        tray: StudioTraySize = StudioTraySize.ROW,
        font: Float = 1f,
        full: Boolean = false,
    ) = StudioPlan(width, height, height, tray, font, full)

    @Test
    fun thePictureKeepsHalfTheScreenUnlessLargeTextNeedsIt() {
        for ((width, height) in
            listOf(360.dp to 616.dp, 412.dp to 851.dp, 480.dp to 1000.dp)) for (tray in
            StudioTraySize.entries - StudioTraySize.READ) for (font in listOf(1f, 1.5f, 2f)) {
            val picture = plan(width, height, tray, font).picture
            val large = tray == StudioTraySize.TEXT && font > 1f
            val least = height * if (large) 0.35f else 0.5f
            assertTrue("$width x $height $tray $font: $picture", picture >= least)
        }
    }

    @Test
    fun aWidePictureLeavesItsUnusedRoomToTheWordsAndStaysAsLarge() {
        val plan = StudioPlan(412.dp, 851.dp, 851.dp, StudioTraySize.TEXT, 1f, false, 16f / 9)
        assertTrue(plan.bottom > plan(412.dp, 851.dp, StudioTraySize.TALL).bottom + 60.dp)
        assertTrue(plan.picture - 8.dp >= (412.dp - 32.dp) * 9 / 16 - 0.1.dp)
        val rest = StudioPlan(412.dp, 851.dp, 851.dp, StudioTraySize.ROW, 1f, false, 16f / 9)
        assertTrue(rest.timeline > plan(412.dp, 851.dp).timeline)
        assertTrue(rest.picture - 8.dp >= (412.dp - 32.dp) * 9 / 16)
        val tall = StudioPlan(412.dp, 851.dp, 851.dp, StudioTraySize.TEXT, 1f, false, 9f / 19)
        assertEquals(plan(412.dp, 851.dp, StudioTraySize.TALL).bottom, tall.bottom)
    }

    @Test
    fun largeTextOnASmallScreenGetsRoomFromThePicture() {
        val large = StudioPlan(360.dp, 592.dp, 640.dp, StudioTraySize.TEXT, 1.5f, false)
        assertTrue("${large.bottom}", large.bottom >= 240.dp)
        assertTrue("${large.picture}", large.picture >= 200.dp)
    }

    @Test
    fun wordsComeBeforeThePictureWhichStaysInSight() {
        for ((width, height) in listOf(360.dp to 592.dp, 412.dp to 851.dp)) {
            val plan = plan(width, height, StudioTraySize.READ)
            // Title, four lines of text and one row of actions.
            assertTrue("$height ${plan.bottom}", plan.bottom >= 48.dp + 36.dp * 4 + 72.dp)
            assertTrue("$height ${plan.picture}", plan.picture >= height * 0.3f)
        }
        val wide = StudioPlan(412.dp, 851.dp, 851.dp, StudioTraySize.READ, 1f, false, 16f / 9)
        assertTrue(wide.picture - 8.dp >= (412.dp - 32.dp) * 9 / 16 - 0.1.dp)
        val typing = plan(360.dp, 340.dp, StudioTraySize.READ)
        assertEquals(0.dp, typing.header)
        assertTrue(typing.bottom >= 64.dp + 36.dp * 3)
    }

    @Test
    fun theTimelineBesideThePictureStepsAsideForTheWords() {
        val phone = plan(851.dp, 388.dp)
        val covered = plan(851.dp, 388.dp, StudioTraySize.COVER)
        assertTrue(phone.timeline > covered.timeline)
        assertTrue(phone.header + phone.timeline + phone.row <= 388.dp)
        assertEquals(phone.picture, covered.picture)
        assertEquals(0.dp, plan(851.dp, 388.dp, StudioTraySize.READ).timeline)
        val tablet = plan(1280.dp, 752.dp)
        assertEquals(tablet.timeline, plan(1280.dp, 752.dp, StudioTraySize.READ).timeline)
    }

    @Test
    fun aRowOrACoverDoesNotMoveThePicture() {
        assertEquals(
            plan(412.dp, 851.dp, StudioTraySize.ROW).picture,
            plan(412.dp, 851.dp, StudioTraySize.COVER).picture,
        )
        assertTrue(
            plan(412.dp, 851.dp, StudioTraySize.TALL).picture <
                plan(412.dp, 851.dp, StudioTraySize.ROW).picture
        )
    }

    @Test
    fun landscapeAndTabletsPutTheToolsBesideThePicture() {
        val phone = plan(851.dp, 388.dp)
        assertTrue(phone.beside && phone.filmBesidePicture)
        assertTrue(851.dp - phone.pane >= 400.dp)
        assertTrue(phone.picture >= 388.dp / 2)
        val tablet = plan(1280.dp, 752.dp)
        assertTrue(tablet.beside && !tablet.filmBesidePicture)
        assertTrue(tablet.picture >= 752.dp / 2)
        assertTrue(tablet.roomy && !phone.roomy)
        assertTrue("every tool fits in the row", tablet.pane >= ActionWidth * 7 + 16.dp)
        for ((width, height) in
            listOf(1280.dp to 752.dp, 851.dp to 388.dp, 412.dp to 851.dp)) assertEquals(
            plan(width, height).transportUnderPicture,
            plan(width, height, full = true).transportUnderPicture,
        )
        assertFalse(plan(600.dp, 900.dp).beside)
    }

    @Test
    fun fullScreenLeavesOnlyThePictureAndThePlayer() {
        val plan = plan(412.dp, 851.dp, full = true)
        assertEquals(851.dp - plan.transport, plan.picture)
    }

    @Test
    fun theActualProjectAspectFitsWithoutStretchingOrLeavingUnusedSpaceOnBothAxes() {
        for (base in
            listOf(
                StudioSize(1080.0, 2340.0),
                StudioSize(1920.0, 1080.0),
                StudioSize(720.0, 720.0),
            )) {
            for (bounds in listOf(Size(288f, 88f), Size(288f, 560f), Size(380f, 475f))) {
                val output = fitStudioPreview(base, bounds)
                assertEquals(base.width / base.height, output.width / output.height, 0.00001)
                assertTrue(output.width <= bounds.width + 0.01)
                assertTrue(output.height <= bounds.height + 0.01)
                assertTrue(
                    output.width >= bounds.width - 0.01 || output.height >= bounds.height - 0.01
                )
            }
        }
    }
}
