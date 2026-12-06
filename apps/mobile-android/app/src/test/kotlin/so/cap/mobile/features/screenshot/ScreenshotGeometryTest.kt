package so.cap.mobile.features.screenshot

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.DeviceStyle
import so.cap.kit.InsetRect
import so.cap.kit.ScreenInsets
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect
import so.cap.kit.StudioSize

class ScreenshotGeometryTest {
    private val project =
        ScreenshotProject(
            "hole",
            1080,
            2400,
            background =
                BackgroundConfiguration(
                    padding = 0.0,
                    device = DeviceStyle(frame = true, punchHole = true),
                ),
            insets = ScreenInsets(1080, 2400, 72, listOf(InsetRect(510, 18, 570, 78))),
        )

    private fun geometry(project: ScreenshotProject) =
        ScreenshotGeometry.of(
            project,
            StudioSize(project.visibleTrack.width * 1.1, project.visibleTrack.height * 1.1),
        )

    @Test
    fun theCameraHoleSitsOnTheCapturedCutout() {
        val geometry = geometry(project)
        val hole = checkNotNull(geometry.punchHole(project))
        assertEquals(geometry.display.x + 540 * geometry.scale, hole.x, 1e-6)
        assertEquals(geometry.display.y + 48 * geometry.scale, hole.y, 1e-6)
    }

    @Test
    fun aCropFromTheLeftMovesTheHoleWithTheCapturedScreen() {
        val cropped = project.copy(crop = ScreenshotRect(200.0, 0.0, 880.0, 2400.0))
        val geometry = geometry(cropped)
        val hole = checkNotNull(geometry.punchHole(cropped))
        assertEquals(geometry.display.x + 340 * geometry.scale, hole.x, 1e-6)
        assertEquals(geometry.display.y + 48 * geometry.scale, hole.y, 1e-6)
    }

    @Test
    fun aCropThatRemovesTheTopOfTheScreenHasNoCameraHole() {
        for (top in listOf(300.0, 20.0)) {
            val cropped = project.copy(crop = ScreenshotRect(0.0, top, 1080.0, 2400.0 - top))
            assertNull(geometry(cropped).punchHole(cropped))
        }
        val imported =
            project.copy(insets = null, crop = ScreenshotRect(0.0, 300.0, 1080.0, 2100.0))
        assertNull(geometry(imported).punchHole(imported))
    }
}
