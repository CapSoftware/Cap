package so.cap.mobile.features.screenshot

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.MaskType
import so.cap.kit.Rgb
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect
import so.cap.kit.Screenshots

class ScreenshotEditorModelTest {
    private val saved = mutableListOf<ScreenshotProject>()
    private var ids = 0
    private val model =
        ScreenshotEditorModel(
            ScreenshotProject("s", 1000, 2000),
            { saved += it },
            { it.text.orEmpty().length * it.strokeWidth * 5 to it.strokeWidth * 10 },
        ) {
            "a" + ++ids
        }

    private fun stroke(from: AnnotationPoint, to: AnnotationPoint) {
        model.press(from, SLOP)
        model.drag(to)
        model.release()
    }

    @Test
    fun anArrowDraggedOutIsKeptSelectedAndCanBeUndone() {
        model.choose(ScreenshotEditorModel.Tool.ARROW)

        stroke(AnnotationPoint(100.0, 100.0), AnnotationPoint(300.0, 250.0))

        val arrow = model.project.annotations.single()
        assertEquals(AnnotationType.ARROW, arrow.type)
        assertEquals(ScreenshotRect(100.0, 100.0, 200.0, 150.0), arrow.bounds)
        assertEquals(Screenshots.DEFAULT_COLOR, arrow.strokeColor)
        assertEquals("a1", model.selected)
        assertEquals(listOf(model.project), saved)
        model.undo()
        assertTrue(model.project.annotations.isEmpty())
        assertNull(model.selected)
        model.redo()
        assertEquals(listOf(arrow), model.project.annotations)
    }

    @Test
    fun aDragTooShortToSeeAddsNothing() {
        model.choose(ScreenshotEditorModel.Tool.RECTANGLE)

        stroke(AnnotationPoint(100.0, 100.0), AnnotationPoint(102.0, 101.0))

        assertTrue(model.project.annotations.isEmpty())
        assertFalse(model.canUndo)
        assertTrue(saved.isEmpty())
    }

    @Test
    fun aShapeShowsWhileItIsDrawnButSavesOnlyWhenReleased() {
        model.choose(ScreenshotEditorModel.Tool.CIRCLE)

        model.press(AnnotationPoint(0.0, 0.0), SLOP)
        model.drag(AnnotationPoint(50.0, 50.0))
        model.drag(AnnotationPoint(80.0, 90.0))

        assertEquals(
            ScreenshotRect(0.0, 0.0, 80.0, 90.0),
            model.project.annotations.single().bounds,
        )
        assertTrue(saved.isEmpty())
        model.release()
        assertEquals(1, saved.size)
    }

    @Test
    fun aFreehandLineKeepsEveryPoint() {
        model.choose(ScreenshotEditorModel.Tool.DRAW)

        model.press(AnnotationPoint(10.0, 10.0), SLOP)
        model.drag(AnnotationPoint(20.0, 30.0))
        model.drag(AnnotationPoint(40.0, 25.0))
        model.release()

        assertEquals(
            listOf(
                AnnotationPoint(10.0, 10.0),
                AnnotationPoint(20.0, 30.0),
                AnnotationPoint(40.0, 25.0),
            ),
            model.project.annotations.single().points,
        )
    }

    @Test
    fun blurAndPixelateMakeMasksOfTheirKind() {
        model.choose(ScreenshotEditorModel.Tool.BLUR)
        stroke(AnnotationPoint(0.0, 0.0), AnnotationPoint(100.0, 40.0))
        model.choose(ScreenshotEditorModel.Tool.PIXELATE)
        stroke(AnnotationPoint(0.0, 100.0), AnnotationPoint(100.0, 140.0))

        assertEquals(
            listOf(MaskType.BLUR, MaskType.PIXELATE),
            model.project.annotations.map { it.maskType },
        )
        assertTrue(model.project.annotations.all { it.type == AnnotationType.MASK })
    }

    @Test
    fun theSelectToolMovesTheAnnotationUnderTheFinger() {
        model.choose(ScreenshotEditorModel.Tool.RECTANGLE)
        stroke(AnnotationPoint(100.0, 100.0), AnnotationPoint(200.0, 200.0))
        model.choose(ScreenshotEditorModel.Tool.SELECT)

        model.press(AnnotationPoint(150.0, 150.0), SLOP)
        model.drag(AnnotationPoint(160.0, 155.0))
        model.drag(AnnotationPoint(170.0, 160.0))
        model.release()

        assertEquals(
            ScreenshotRect(120.0, 110.0, 100.0, 100.0),
            model.project.annotations.single().bounds,
        )
        assertEquals(2, saved.size)
    }

    @Test
    fun recolouringTheSelectionChangesItAndTheNextShape() {
        model.choose(ScreenshotEditorModel.Tool.ARROW)
        stroke(AnnotationPoint(0.0, 0.0), AnnotationPoint(100.0, 100.0))
        val green = Screenshots.COLORS[3]

        model.pick(green)
        model.stroke(12.0)

        val arrow = model.project.annotations.single()
        assertEquals(green, arrow.strokeColor)
        assertEquals(12.0, arrow.strokeWidth, 0.0)
        assertEquals(green, model.color)
    }

    @Test
    fun highlightsStartYellowAndOtherToolsGoBackToRed() {
        model.choose(ScreenshotEditorModel.Tool.HIGHLIGHT)
        assertEquals(Screenshots.HIGHLIGHT_COLOR, model.color)

        model.choose(ScreenshotEditorModel.Tool.ARROW)
        assertEquals(Screenshots.DEFAULT_COLOR, model.color)
    }

    @Test
    fun typedTextIsSavedWhenFinishedAndBlankTextIsDropped() {
        model.choose(ScreenshotEditorModel.Tool.TEXT)

        model.tap(AnnotationPoint(100.0, 100.0), SLOP)
        model.type("Look here")
        assertTrue(saved.isEmpty())
        model.finishText()
        model.tap(AnnotationPoint(600.0, 600.0), SLOP)
        model.type("   ")
        model.finishText()

        assertEquals(listOf("Look here"), model.project.annotations.map { it.text })
        assertNull(model.editingText)
        assertEquals(1, saved.size)
    }

    @Test
    fun tappingExistingTextEditsItInPlace() {
        model.choose(ScreenshotEditorModel.Tool.TEXT)
        model.tap(AnnotationPoint(100.0, 100.0), SLOP)
        model.type("Old")
        model.finishText()

        model.tap(AnnotationPoint(100.0, 100.0), SLOP)
        model.type("New")
        model.finishText()

        assertEquals(listOf("New"), model.project.annotations.map { it.text })
    }

    @Test
    fun aLabelAnswersTapsAcrossTheWholeOfItsText() {
        model.choose(ScreenshotEditorModel.Tool.TEXT)
        model.tap(AnnotationPoint(100.0, 100.0), SLOP)
        model.type("Hello")
        model.finishText()

        val label = model.project.annotations.single()
        assertEquals(ScreenshotRect(100.0, 100.0, 150.0, 60.0), label.bounds)
        model.tap(AnnotationPoint(240.0, 150.0), SLOP)
        assertEquals(label.id, model.editingText)
        model.finishText()
        model.choose(ScreenshotEditorModel.Tool.SELECT)
        model.tap(AnnotationPoint(240.0, 150.0), SLOP)
        assertEquals(label.id, model.selected)
        model.stroke(12.0)
        assertEquals(
            ScreenshotRect(100.0, 100.0, 300.0, 120.0),
            model.project.annotations.single().bounds,
        )
    }

    @Test
    fun aCropTooSmallIsIgnoredAndALargerOneIsKept() {
        model.choose(ScreenshotEditorModel.Tool.CROP)

        stroke(AnnotationPoint(10.0, 10.0), AnnotationPoint(20.0, 20.0))
        assertNull(model.project.crop)
        stroke(AnnotationPoint(600.0, 900.0), AnnotationPoint(100.0, 100.0))

        assertEquals(ScreenshotRect(100.0, 100.0, 500.0, 800.0), model.project.crop)
        model.resetCrop()
        assertNull(model.project.crop)
    }

    @Test
    fun draggingIntoThePaddingCannotCropAnImageSmallerThanTheMinimumOnEitherAxis() {
        for ((width, height) in listOf(20 to 1000, 1000 to 20)) {
            val image = ScreenshotProject("strip", width, height)
            val editor = ScreenshotEditorModel(image, { saved += it }, { 0.0 to 0.0 })
            editor.choose(ScreenshotEditorModel.Tool.CROP)

            editor.press(AnnotationPoint(10.0, 10.0), SLOP)
            editor.drag(AnnotationPoint(50.0, 50.0))
            assertNull(editor.project.crop)
            editor.release()

            assertEquals(image, editor.project)
            assertFalse(editor.canUndo)
            assertTrue(saved.isEmpty())
        }
    }

    @Test
    fun aCropCanUseTheFullMinimumWidthOrHeightAtTheImageEdge() {
        for ((width, height) in listOf(32 to 1000, 1000 to 32)) {
            val image = ScreenshotProject("strip", width, height)
            val editor = ScreenshotEditorModel(image, { saved += it }, { 0.0 to 0.0 })
            editor.choose(ScreenshotEditorModel.Tool.CROP)

            editor.press(AnnotationPoint(32.0, 32.0), SLOP)
            editor.drag(AnnotationPoint(0.0, 0.0))
            editor.release()

            assertEquals(ScreenshotRect(0.0, 0.0, 32.0, 32.0), editor.project.crop)
            assertTrue(editor.canUndo)
        }
    }

    @Test
    fun deletingTheSelectionRemovesOnlyIt() {
        model.choose(ScreenshotEditorModel.Tool.ARROW)
        stroke(AnnotationPoint(0.0, 0.0), AnnotationPoint(100.0, 100.0))
        stroke(AnnotationPoint(500.0, 500.0), AnnotationPoint(600.0, 600.0))

        model.deleteSelected()

        assertEquals(listOf("a1"), model.project.annotations.map { it.id })
        assertNull(model.selected)
    }

    @Test
    fun arrowsStartBlueAndOfferTheDesignedSwatches() {
        assertEquals(Rgb(0x47, 0x85, 0xFF), Screenshots.DEFAULT_COLOR)
        assertEquals(
            listOf(
                Rgb(0x47, 0x85, 0xFF),
                Rgb(0x2E, 0xB4, 0xFF),
                Rgb(0xFF, 0xD6, 0x0A),
                Rgb(0xFF, 0x8A, 0x00),
                Rgb(0x30, 0xA4, 0x6C),
                Rgb(0xFF, 0xFF, 0xFF),
                Rgb(0x11, 0x11, 0x11),
            ),
            Screenshots.COLORS,
        )
    }

    @Test
    fun anArrowHandleResizesItsOwnEnd() {
        model.choose(ScreenshotEditorModel.Tool.ARROW)
        stroke(AnnotationPoint(100.0, 100.0), AnnotationPoint(300.0, 250.0))

        model.press(AnnotationPoint(300.0, 250.0), SLOP)
        model.drag(AnnotationPoint(340.0, 280.0))
        model.release()

        val arrow = model.project.annotations.single()
        assertEquals(100.0, arrow.x, 0.0)
        assertEquals(100.0, arrow.y, 0.0)
        assertEquals(240.0, arrow.width, 0.0)
        assertEquals(180.0, arrow.height, 0.0)
    }

    @Test
    fun anArrowHandleCatchesAPressInsideItsVisibleReach() {
        model.choose(ScreenshotEditorModel.Tool.ARROW)
        stroke(AnnotationPoint(100.0, 100.0), AnnotationPoint(300.0, 250.0))

        model.press(AnnotationPoint(308.0, 250.0), SLOP)
        model.drag(AnnotationPoint(328.0, 260.0))
        model.release()

        val arrow = model.project.annotations.single()
        assertEquals(100.0, arrow.x, 0.0)
        assertEquals(100.0, arrow.y, 0.0)
        assertEquals(228.0, arrow.width, 0.0)
        assertEquals(160.0, arrow.height, 0.0)
    }

    @Test
    fun draggingInsideASelectedArrowMovesIt() {
        model.choose(ScreenshotEditorModel.Tool.ARROW)
        stroke(AnnotationPoint(100.0, 100.0), AnnotationPoint(300.0, 250.0))

        model.press(AnnotationPoint(200.0, 175.0), SLOP)
        model.drag(AnnotationPoint(230.0, 205.0))
        model.release()

        val arrow = model.project.annotations.single()
        assertEquals(130.0, arrow.x, 0.0)
        assertEquals(130.0, arrow.y, 0.0)
        assertEquals(200.0, arrow.width, 0.0)
        assertEquals(150.0, arrow.height, 0.0)
    }

    @Test
    fun choosingAToolOpensItsPanelAndDoneClosesIt() {
        model.choose(ScreenshotEditorModel.Tool.ARROW)

        assertEquals(ScreenshotEditorModel.Tool.ARROW, model.panel)

        model.closePanel()

        assertNull(model.panel)
    }

    private companion object {
        const val SLOP = 8.0
    }
}
