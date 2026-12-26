package so.cap.mobile.features.studio

import androidx.compose.ui.geometry.Size
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.StudioSize

class EditorLayoutTest {
    @Test
    fun thePortraitEditorKeepsTwoRowsBelowTheTimeline() {
        val height = 851.dp
        val layout = EditorLayout(412.dp, height, EditorTray.TOOLS, video = true, fontScale = 1f)
        assertEquals(68.dp, layout.bar)
        assertEquals(70.dp, layout.transport)
        assertEquals(102.dp, layout.timeline)
        assertEquals(136.dp, layout.trayHeight)
        assertEquals(
            475.dp,
            height - layout.bar - layout.transport - layout.timeline - layout.trayHeight,
        )
        assertEquals(4, editorColumns(layout.trayWidth - 28.dp, 80.dp, 4))

        val panel = EditorLayout(412.dp, height, EditorTray.PANEL, video = true, fontScale = 1f)
        val preview = height - panel.bar - panel.transport - panel.timeline - panel.trayHeight
        assertEquals(304f, preview.value, 1f)
        assertTrue(panel.trayHeight >= 320.dp)
        assertTrue(panel.transport >= 48.dp)
        assertTrue(panel.timeline >= 48.dp)
    }

    @Test
    fun aSmallPhoneKeepsEveryPartOnScreenAndRoomForThePanel() {
        for (width in listOf(320.dp, 360.dp)) {
            for (height in listOf(420.dp, 568.dp)) {
                for (tray in listOf(EditorTray.TOOLS, EditorTray.PANEL, EditorTray.OUTPUT)) {
                    val layout = EditorLayout(width, height, tray, video = true, fontScale = 2f)
                    assertTrue(layout.bar >= 48.dp)
                    assertTrue(layout.trayHeight >= 96.dp)
                    val reserved =
                        layout.bar + layout.transport + layout.timeline + layout.trayHeight
                    assertTrue(height - reserved >= 88.dp)
                    if (tray == EditorTray.OUTPUT) {
                        assertEquals(0.dp, layout.timeline)
                        assertEquals(0.dp, layout.transport)
                    } else {
                        assertTrue(layout.transport >= 48.dp)
                        assertTrue(layout.timeline >= 48.dp)
                    }
                }
            }
        }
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

    @Test
    fun shortLandscapePutsTheTrayBesideThePreviewAndLeavesRoomForBoth() {
        val layout = EditorLayout(640.dp, 320.dp, EditorTray.PANEL, video = true, fontScale = 2f)
        assertTrue(layout.side)
        assertTrue(layout.trayWidth >= 280.dp)
        assertTrue(640.dp - layout.trayWidth >= 300.dp)
        assertEquals(320.dp - layout.bar, layout.trayHeight)
        assertTrue(320.dp - layout.bar - layout.transport - layout.timeline >= 88.dp)
    }

    @Test
    fun theGridReflowsBeforeClippingAButtonOrItsLabel() {
        for (width in listOf(292.dp, 332.dp, 384.dp, 520.dp)) {
            for (label in listOf(30.dp, 80.dp, 155.dp)) {
                val columns = editorColumns(width, label, 4)
                assertTrue(columns in 1..4)
                assertTrue(width / columns >= maxOf(48.dp, label + 4.dp))
            }
        }
    }
}
