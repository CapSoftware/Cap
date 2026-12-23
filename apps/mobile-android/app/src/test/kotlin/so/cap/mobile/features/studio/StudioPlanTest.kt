package so.cap.mobile.features.studio

import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StudioPlanTest {
    private fun plan(
        width: Dp,
        height: Dp,
        tray: StudioTraySize = StudioTraySize.ROW,
        font: Float = 1f,
        full: Boolean = false,
    ) = StudioPlan(width, height, height, tray, font, full)

    @Test
    fun thePictureKeepsHalfTheScreenWhateverIsOpen() {
        for ((width, height) in
            listOf(360.dp to 616.dp, 412.dp to 851.dp, 480.dp to 1000.dp)) for (tray in
            StudioTraySize.entries) for (font in listOf(1f, 1.5f, 2f)) {
            val picture = plan(width, height, tray, font).picture
            assertTrue("$width x $height $tray $font: $picture", picture >= height / 2)
        }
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
        assertTrue(tablet.timeline > phone.timeline && tablet.picture >= 752.dp / 2)
        assertFalse(plan(600.dp, 900.dp).beside)
    }

    @Test
    fun fullScreenLeavesOnlyThePictureAndThePlayer() {
        val plan = plan(412.dp, 851.dp, full = true)
        assertEquals(851.dp - plan.transport, plan.picture)
    }
}
