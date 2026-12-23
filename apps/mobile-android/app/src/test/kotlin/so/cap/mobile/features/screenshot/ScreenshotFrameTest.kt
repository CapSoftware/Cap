package so.cap.mobile.features.screenshot

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.DeviceFinish
import so.cap.kit.DeviceStyle
import so.cap.kit.LookKind
import so.cap.kit.ScreenInsets
import so.cap.kit.ScreenshotLooks
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect

class ScreenshotFrameTest {
    private val captured =
        ScreenshotProject("capture", 400, 800, insets = ScreenInsets(400, 800, 32))
    private val saved = mutableListOf<ScreenshotProject>()

    private fun editor(project: ScreenshotProject) =
        ScreenshotEditorModel(
            project,
            null,
            onChange = { saved += it },
            measureText = { _, _ -> 0.0 to 0.0 },
        )

    @Test
    fun changingTheFrameAndCleaningAreSeparateUndoableEdits() {
        val model = editor(captured)
        model.choose(Tool.FRAME)
        val original = captured.background.device
        assertFalse(original.frame)
        assertFalse(original.cleanStatusBar)
        assertTrue(saved.isEmpty())

        val framed = original.copy(frame = true, finish = DeviceFinish.LIGHT, punchHole = false)
        model.changeDevice(framed)
        val first = captured.copy(background = captured.background.copy(device = framed))
        assertEquals(first, saved.single())
        val cleaned = framed.copy(cleanStatusBar = true)
        model.changeDevice(cleaned)
        val second = captured.copy(background = captured.background.copy(device = cleaned))
        assertEquals(second, model.project)
        model.undo()
        assertEquals(first, model.project)
        model.undo()
        assertEquals(captured, model.project)
        model.redo()
        model.redo()
        assertEquals(second, model.project)
        assertEquals(listOf(first, second, first, captured, first, second), saved)
    }

    @Test
    fun importsAndInvalidInsetsCannotTurnOnCleaning() {
        for (insets in
            listOf(
                null,
                ScreenInsets(400, 800, 0),
                ScreenInsets(0, 800, 32),
                ScreenInsets(400, 800, 801),
            )) {
            val project = captured.copy(insets = insets)
            val model = editor(project)
            assertFalse(model.canCleanStatusBar)
            model.changeDevice(project.background.device.copy(cleanStatusBar = true))
            assertEquals(project, model.project)
            assertFalse(model.canUndo)
            model.changeDevice(project.background.device.copy(frame = true))
            assertTrue(model.project.background.device.frame)
            assertEquals(insets, model.project.insets)
            assertFalse(model.project.background.device.cleanStatusBar)
        }
    }

    @Test
    fun croppingOutTheMeasuredBarHidesCleaningWithoutLosingTheEdit() {
        val model = editor(captured.copy(insets = ScreenInsets(800, 1600, 64)))
        model.changeDevice(model.project.background.device.copy(cleanStatusBar = true))
        val styled = model.project
        model.change(styled.cropping(ScreenshotRect(40.0, 0.0, 340.0, 400.0)))
        assertTrue(model.canCleanStatusBar)
        model.change(styled.cropping(ScreenshotRect(40.0, 32.0, 340.0, 400.0)))
        assertFalse(model.canCleanStatusBar)
        assertTrue(model.project.background.device.cleanStatusBar)
        model.resetCrop()
        assertTrue(model.canCleanStatusBar)
        assertEquals(styled, model.project)
        model.undo()
        assertFalse(model.canCleanStatusBar)
    }

    @Test
    fun aLookChangesEverythingButTheCleanStatusBar() {
        val model = editor(captured)
        model.changeDevice(captured.background.device.copy(cleanStatusBar = true))
        val looks = ScreenshotLooks.all(captured.visibleTrack, emptyList(), DeviceStyle())

        for (look in looks) model.use(look)

        val phone = model.project.background
        assertEquals(LookKind.PHONE, looks.last().kind)
        assertTrue(phone.device.frame)
        assertTrue(phone.device.cleanStatusBar)
        assertEquals(looks.last().background.source, phone.source)
        assertEquals(EditName(Edit.FRAME), model.undo())
    }

    @Test
    fun aSettingBeingDraggedIsOneEditAndCanBeDropped() {
        val model = editor(captured)
        fun padded(padding: Double) =
            captured.copy(background = captured.background.copy(padding = padding))

        model.adjust(padded(10.0))
        assertFalse(model.canUndo)
        model.dropAdjusting()
        assertEquals(captured, model.project)
        model.adjust(padded(10.0))
        model.adjust(padded(20.0))
        model.finishAdjusting()

        assertEquals(listOf(padded(20.0)), saved)
        model.adjust(padded(40.0))
        model.choose(Tool.ARROW)
        assertEquals(padded(20.0), model.project)
    }
}
