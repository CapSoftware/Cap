package so.cap.mobile.features.studio

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class EditorLayoutTest {
    @Test
    fun theArtboardsSafeAreaGivesTheArtboardsPositions() {
        val layout = EditorLayout.of(412.dp, 877.dp)

        assertEquals(58f, layout.previewTop.value, 0.01f)
        assertEquals(344f, layout.preview.height.value, 0.01f)
        assertEquals(194f, layout.preview.width.value, 0.01f)
        assertEquals(580f, layout.preview.height.value * layout.rootScale, 0.01f)
        assertEquals(652f, layout.timeTop.value, 0.01f)
        assertEquals(708f, layout.timelineTop.value, 0.01f)
        assertEquals(414f, layout.panelTimelineTop.value, 0.01f)
        assertEquals(462f, layout.panelTop.value, 0.01f)
    }

    @Test
    fun aSmallPhoneKeepsEveryPartOnScreenAndRoomForThePanel() {
        val height = 568.dp
        val layout = EditorLayout.of(360.dp, height)

        assertTrue(layout.toolsTop + 56.dp <= height)
        assertTrue(layout.panelHeight >= 320.dp)
        assertTrue(layout.preview.height * layout.rootScale >= layout.preview.height)
        assertTrue(layout.panelTop + layout.panelHeight <= height)
    }

    @Test
    fun aNarrowPhoneNarrowsThePreviewInsteadOfOverflowing() {
        val width = 320.dp
        val layout = EditorLayout.of(width, 900.dp)

        assertTrue(layout.preview.width * layout.rootScale <= width - 48.dp)
    }

    @Test
    fun toolTilesThatFitKeepTheirWidth() {
        assertEquals(80f, toolTileWidth(400.dp, 80.dp, 3).value, 0.01f)
    }

    @Test
    fun anOverflowingToolRowEndsHalfwayThroughATile() {
        listOf(300.dp, 346.dp, 397.dp, 520.dp).forEach { available ->
            val tile = toolTileWidth(available, 80.dp, 7)
            val shown = available / tile
            assertTrue(tile >= 80.dp)
            assertEquals(0.5f, shown - shown.toInt(), 0.001f)
        }
    }
}
