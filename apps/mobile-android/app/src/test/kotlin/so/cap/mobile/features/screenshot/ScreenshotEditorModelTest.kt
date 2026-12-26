package so.cap.mobile.features.screenshot

import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.Annotation
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.BoxHandle
import so.cap.kit.MaskType
import so.cap.kit.PictureScanner
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect
import so.cap.kit.Screenshots
import so.cap.kit.end

class ScreenshotEditorModelTest {
    private val saved = mutableListOf<ScreenshotProject>()
    private val tastes = mutableListOf<ScreenshotTaste>()
    private val felt = mutableListOf<ScreenshotEditorModel.Feel>()
    private var ids = 0
    private val model = editor(ScreenshotProject("s", 400, 800))

    private fun editor(project: ScreenshotProject, taste: ScreenshotTaste = ScreenshotTaste()) =
        ScreenshotEditorModel(
                project,
                null,
                taste,
                onChange = { saved += it },
                onTaste = { tastes += it },
                measureText = { mark, _ ->
                    mark.text.orEmpty().length * mark.strokeWidth * 3 to mark.strokeWidth * 6
                },
                newId = { "a" + ++ids },
            )
            .also { it.onFeel = { feel -> felt += feel } }

    private fun at(x: Double, y: Double) = AnnotationPoint(x, y)

    private fun ScreenshotEditorModel.stroke(vararg points: AnnotationPoint): Boolean {
        val held = press(points.first(), REACH)
        for (point in points.drop(1)) drag(point, REACH)
        release()
        return held
    }

    private fun only(): Annotation = model.project.annotations.single()

    @Test
    fun anArrowDraggedOutIsKeptSelectedAndUndoneByName() {
        model.stroke(at(100.0, 100.0), at(300.0, 250.0))

        val arrow = only()
        assertEquals(AnnotationType.ARROW, arrow.type)
        assertEquals(ScreenshotRect(100.0, 100.0, 200.0, 150.0), arrow.bounds)
        assertEquals(Screenshots.DEFAULT_COLOR, arrow.strokeColor)
        assertEquals("a1", model.selected)
        assertEquals(listOf(model.project), saved)
        assertEquals(EditName(Edit.ADD, MarkKind.ARROW), model.undo())
        assertTrue(model.project.annotations.isEmpty())
        assertNull(model.selected)
        assertEquals(EditName(Edit.ADD, MarkKind.ARROW), model.redo())
        assertEquals(listOf(arrow), model.project.annotations)
    }

    @Test
    fun aLongPageScrollsUntilAToolIsPickedAndAgainOnceItIsPutDown() {
        val page = editor(ScreenshotProject("p", 400, 3000), ScreenshotTaste(Tool.HIDE))
        assertNull(page.tool)

        assertFalse(page.stroke(at(200.0, 900.0), at(200.0, 300.0)))
        page.tap(at(200.0, 900.0), REACH)
        assertEquals(emptyList<Annotation>(), page.project.annotations)

        page.choose(Tool.ARROW)
        assertTrue(page.stroke(at(100.0, 900.0), at(300.0, 700.0)))
        page.choose(Tool.ARROW)
        assertNull(page.tool)
        assertFalse(page.stroke(at(100.0, 900.0), at(300.0, 700.0)))

        page.tap(page.project.annotations.single().end, REACH)
        assertEquals("a1", page.selected)
        assertEquals(1, page.project.annotations.size)
        assertEquals(
            Tool.HIDE,
            editor(ScreenshotProject("s", 400, 800), ScreenshotTaste(Tool.HIDE)).tool,
        )
    }

    @Test
    fun aBoxWithoutWidthIsNotKept() {
        for (kind in listOf(MarkKind.BLUR, MarkKind.BOX)) {
            model.choose(Tool.of(kind))
            model.choose(kind)
            model.stroke(at(200.0, 300.0), at(200.0, 600.0))
        }

        assertTrue(model.project.annotations.isEmpty())
        assertTrue(saved.isEmpty())
    }

    @Test
    fun aDragTooShortToSeeAddsNothing() {
        model.choose(MarkKind.BOX)
        model.choose(Tool.SHAPE)

        model.stroke(at(100.0, 100.0), at(102.0, 101.0))

        assertTrue(model.project.annotations.isEmpty())
        assertFalse(model.canUndo)
        assertTrue(saved.isEmpty())
    }

    @Test
    fun aShapeShowsWhileItIsDrawnButSavesOnlyWhenReleased() {
        model.choose(Tool.SHAPE)
        model.choose(MarkKind.CIRCLE)

        model.press(at(10.0, 10.0), REACH)
        model.drag(at(50.0, 50.0), REACH)
        model.drag(at(80.0, 90.0), REACH)

        assertEquals(ScreenshotRect(10.0, 10.0, 70.0, 80.0), only().bounds)
        assertTrue(saved.isEmpty())
        model.release()
        assertEquals(1, saved.size)
    }

    @Test
    fun aSecondFingerWhileDrawingLeavesNothingBehind() {
        model.press(at(100.0, 100.0), REACH)
        model.drag(at(200.0, 200.0), REACH)

        assertFalse(model.beginPinch())
        model.cancel()

        assertTrue(model.project.annotations.isEmpty())
        assertFalse(model.canUndo)
    }

    @Test
    fun draggingTheMiddleBendsAnArrowAndMovingAnEndKeepsTheCurve() {
        model.stroke(at(100.0, 200.0), at(300.0, 200.0))

        model.stroke(at(200.0, 200.0), at(200.0, 150.0))
        assertEquals(at(200.0, 150.0), only().bend)
        assertEquals(EditName(Edit.RESHAPE, MarkKind.ARROW), model.history.undoName)

        model.stroke(at(300.0, 200.0), at(100.0, 400.0))
        val bend = checkNotNull(only().bend)
        assertEquals(150.0, bend.x, 1e-6)
        assertEquals(300.0, bend.y, 1e-6)

        model.stroke(bend, at(102.0, 300.0))
        assertNull(only().bend)
    }

    @Test
    fun anArrowEndFollowsTheFingerAndTheOtherEndStays() {
        model.stroke(at(100.0, 100.0), at(300.0, 250.0))

        model.stroke(at(306.0, 250.0), at(340.0, 280.0))

        assertEquals(100.0, only().x, 0.0)
        assertEquals(100.0, only().y, 0.0)
        assertEquals(at(340.0, 280.0), only().end)
    }

    @Test
    fun aMarkIsMovedByItsLineWithoutLeavingTheToolInHand() {
        model.choose(Tool.SHAPE)
        model.stroke(at(100.0, 100.0), at(200.0, 220.0))
        model.choose(Tool.ARROW)

        model.stroke(at(130.0, 100.0), at(145.0, 117.0), at(163.0, 142.0))

        assertEquals(ScreenshotRect(133.0, 142.0, 100.0, 120.0), only().bounds)
        assertEquals(Tool.ARROW, model.tool)
        assertEquals(MarkKind.BOX, model.kind)
        assertEquals(EditName(Edit.MOVE, MarkKind.BOX), model.history.undoName)
    }

    @Test
    fun anArrowCanStartInsideABoxThatIsNotInHand() {
        model.choose(Tool.SHAPE)
        model.stroke(at(100.0, 100.0), at(300.0, 300.0))
        model.choose(Tool.ARROW)

        model.stroke(at(200.0, 200.0), at(250.0, 160.0))

        assertEquals(
            listOf(AnnotationType.RECTANGLE, AnnotationType.ARROW),
            model.project.annotations.map { it.type },
        )
    }

    @Test
    fun aMarkCarriedOffThePictureIsDeletedAndComesBackWithUndo() {
        model.choose(Tool.SHAPE)
        model.stroke(at(100.0, 100.0), at(200.0, 200.0))
        val box = only()
        felt.clear()

        model.press(at(100.0, 150.0), REACH)
        model.drag(at(-40.0, 150.0), REACH)
        assertFalse(model.leaving)
        model.drag(at(-80.0, 150.0), REACH)
        assertTrue(model.leaving)
        val left = model.project.annotations.single()
        model.drag(at(-90.0, 150.0), REACH)
        model.drag(at(-80.0, 150.0), REACH)
        model.release()
        assertEquals(1, felt.count { it == ScreenshotEditorModel.Feel.LEAVE })
        assertFalse(ScreenshotEditorModel.Feel.DELETE in felt)

        assertTrue(model.project.annotations.isEmpty())
        val gone = checkNotNull(model.departed)
        assertEquals(left, gone.project.annotations.single { it.id == gone.id })
        assertEquals(EditName(Edit.DELETE, MarkKind.BOX), model.undo())
        assertEquals(box, only())
    }

    @Test
    fun aMovedMarkLinesUpWithAnotherAndSaysSoOnce() {
        model.choose(Tool.SHAPE)
        model.stroke(at(100.0, 100.0), at(200.0, 200.0))
        model.choose(Tool.SHAPE)
        model.stroke(at(120.0, 400.0), at(290.0, 480.0))
        felt.clear()

        model.press(at(120.0, 440.0), REACH)
        model.drag(at(106.0, 440.0), REACH)
        assertEquals(100.0, model.guides.x!!, 0.0)
        model.drag(at(104.0, 440.0), REACH)
        model.release()

        assertEquals(100.0, model.project.annotations.last().x, 0.0)
        assertEquals(listOf(ScreenshotEditorModel.Feel.SNAP), felt)
        assertNull(model.guides.x)
    }

    @Test
    fun aRoughCircleIsTidiedAndUndoBringsTheDrawingBack() {
        model.choose(Tool.DRAW)
        val round =
            (0..40).map {
                val angle = 2 * PI * it / 40
                val radius = 80 + 3 * sin(5 * angle)
                at(200 + radius * cos(angle), 300 + radius * sin(angle))
            }

        model.stroke(*round.toTypedArray())

        assertEquals(AnnotationType.CIRCLE, only().type)
        assertEquals("a1", model.selected)
        assertTrue(ScreenshotEditorModel.Feel.TIDY in felt)
        assertEquals(EditName(Edit.TIDY, MarkKind.CIRCLE), model.undo())
        assertEquals(AnnotationType.DRAW, only().type)
    }

    @Test
    fun aDrawingStaysInHandForTheNextStrokeInsteadOfBeingSelected() {
        model.choose(Tool.DRAW)

        model.stroke(at(50.0, 50.0), at(90.0, 120.0), at(60.0, 160.0), at(150.0, 170.0))
        model.stroke(at(60.0, 60.0), at(100.0, 130.0), at(70.0, 170.0), at(160.0, 180.0))

        assertEquals(2, model.project.annotations.size)
        assertNull(model.selected)
    }

    @Test
    fun hidingRemembersItsKindAndASelectedCoverCanChangeIt() {
        model.choose(Tool.HIDE)
        model.stroke(at(20.0, 20.0), at(120.0, 60.0))
        assertEquals(MaskType.BLUR, only().maskType)

        model.choose(MarkKind.PIXELATE)

        assertEquals(MaskType.PIXELATE, only().maskType)
        model.choose(Tool.HIDE)
        model.stroke(at(20.0, 200.0), at(120.0, 260.0))
        assertEquals(MaskType.PIXELATE, model.project.annotations.last().maskType)
        assertEquals(MarkKind.PIXELATE, tastes.last().kind(Tool.HIDE))
    }

    @Test
    fun tapsPlaceStepsThatCountThemselvesAndCloseTheGapWhenOneGoes() {
        model.choose(Tool.STEP)

        for (y in listOf(100.0, 200.0, 300.0)) model.tap(at(200.0, y), REACH)

        val steps = model.project.annotations.map { it.id }
        assertEquals(listOf(1, 2, 3), steps.map(model.project::step))
        model.tap(at(200.0, 200.0), REACH)
        assertEquals(steps[1], model.selected)
        model.deleteSelected()
        assertEquals(listOf(1, 2), listOf(steps[0], steps[2]).map(model.project::step))
    }

    @Test
    fun colourAndSizeChangeTheMarkInHandAndTheNextOne() {
        model.stroke(at(20.0, 20.0), at(120.0, 120.0))
        val green = Screenshots.COLORS[4]

        model.pick(green)
        model.resize(0.7)
        model.resize(1.0)
        model.finishResizing()

        assertEquals(green, only().strokeColor)
        assertEquals(14.0, only().strokeWidth, 1e-9)
        assertEquals(1.0, checkNotNull(model.size), 1e-9)
        assertEquals(3, saved.size)
        model.stroke(at(200.0, 300.0), at(300.0, 500.0))
        assertEquals(green, model.project.annotations.last().strokeColor)
        assertEquals(14.0, model.project.annotations.last().strokeWidth, 1e-9)
        assertEquals(1.0, tastes.last().size(MarkSize.STROKE), 1e-9)
    }

    @Test
    fun theHighlighterKeepsItsOwnColour() {
        model.pick(Screenshots.COLORS[1])
        model.choose(Tool.DRAW)
        model.choose(MarkKind.HIGHLIGHTER)
        assertEquals(Screenshots.HIGHLIGHT_COLOR, model.colour)

        model.pick(Screenshots.COLORS[4])
        model.choose(Tool.ARROW)

        assertEquals(Screenshots.COLORS[1], model.colour)
        assertEquals(Screenshots.COLORS[4], tastes.last().marker)
    }

    @Test
    fun aSizeLooksTheSameOnAPictureWithMorePixels() {
        val small = MarkSize.STROKE.at(0.5, 1.0)
        val large = MarkSize.STROKE.at(0.5, 3.6)

        assertEquals(3.6, large / small, 1e-9)
        assertEquals(0.5, MarkSize.STROKE.place(large, 3.6), 1e-9)
        assertEquals(MarkSize.ZOOM.at(0.5, 1.0), MarkSize.ZOOM.at(0.5, 3.6), 0.0)
    }

    @Test
    fun typedTextIsSavedWhenFinishedAndBlankTextIsDropped() {
        model.choose(Tool.TEXT)

        model.tap(at(60.0, 100.0), REACH)
        model.type("Look here")
        assertTrue(saved.isEmpty())
        model.finishText()
        model.choose(Tool.TEXT)
        model.tap(at(200.0, 600.0), REACH)
        model.type("   ")
        model.finishText()

        assertEquals("Look here", only().text)
        assertNull(model.editingText)
        assertEquals(1, saved.size)
    }

    @Test
    fun tappingWordsEditsThemInPlaceAndClearingThemDeletesThem() {
        model.choose(Tool.TEXT)
        model.tap(at(60.0, 100.0), REACH)
        model.type("Old")
        model.finishText()

        model.tap(at(65.0, 100.0), REACH)
        assertEquals(only().id, model.editingText)
        model.type("New")
        model.finishText()
        assertEquals("New", only().text)
        assertEquals(EditName(Edit.WORDS, MarkKind.TEXT), model.history.undoName)

        model.tap(at(65.0, 100.0), REACH)
        model.type("")
        model.finishText()
        assertTrue(model.project.annotations.isEmpty())
        assertEquals("New", model.undo().let { only().text })
    }

    @Test
    fun wordsTypedNearTheEdgeMoveInToStayOnThePicture() {
        model.choose(Tool.TEXT)
        model.tap(at(380.0, 100.0), REACH)

        model.type("A long label")

        assertTrue(only().bounds.right <= 400.0)
    }

    @Test
    fun pinchingAMarkInHandTurnsAndScalesItAsOneEdit() {
        model.choose(Tool.SHAPE)
        model.stroke(at(100.0, 100.0), at(200.0, 160.0))

        model.press(at(100.0, 130.0), REACH)
        assertTrue(model.beginPinch())
        model.pinch(at(150.0, 130.0), at(160.0, 140.0), 2.0, 30.0)
        model.release()

        assertEquals(200.0, only().width, 1e-6)
        assertEquals(30.0, only().rotation, 1e-6)
        assertEquals(160.0, only().bounds.centre.x, 1e-6)
        assertEquals(2, saved.size)
    }

    @Test
    fun aDuplicateSitsBesideTheFirstInsideThePicture() {
        model.choose(Tool.SHAPE)
        model.stroke(at(300.0, 700.0), at(395.0, 795.0))

        model.duplicate("a1")

        val (first, second) = model.project.annotations
        assertEquals(second.id, model.selected)
        assertTrue(second.x < first.x && second.y < first.y)
        assertEquals(EditName(Edit.DUPLICATE, MarkKind.BOX), model.history.undoName)
    }

    @Test
    fun aCropFollowsACornerAndMovesInsideItsPicture() {
        model.choose(Tool.CROP)

        model.stroke(at(4.0, 4.0), at(104.0, 204.0))
        assertEquals(ScreenshotRect(100.0, 200.0, 300.0, 600.0), model.project.crop)
        model.stroke(at(250.0, 500.0), at(100.0, 100.0))
        assertEquals(ScreenshotRect(0.0, 0.0, 300.0, 600.0), model.project.crop)
        model.resetCrop()

        assertNull(model.project.crop)
        assertEquals(EditName(Edit.CROP), model.history.undoName)
    }

    @Test
    fun aDragInsideAWholePictureIsLeftToTheView() {
        model.choose(Tool.CROP)

        assertFalse(model.stroke(at(200.0, 400.0), at(100.0, 100.0)))

        assertNull(model.project.crop)
    }

    @Test
    fun aCropCannotGoUnderTheSmallestSizeOnAnyPicture() {
        model.choose(Tool.CROP)
        model.stroke(at(0.0, 0.0), at(390.0, 790.0))
        assertEquals(ScreenshotRect(368.0, 768.0, 32.0, 32.0), model.project.crop)

        val strip = editor(ScreenshotProject("strip", 20, 1000))
        strip.choose(Tool.CROP)
        strip.stroke(at(0.0, 0.0), at(10.0, 500.0))
        assertNull(strip.project.crop)
        assertFalse(strip.canUndo)
    }

    @Test
    fun aSideCanBeTrimmedWithoutTouchingThePicture() {
        model.choose(Tool.CROP)

        model.trim(BoxHandle(0, -1))
        model.trim(BoxHandle(1, 0))

        assertEquals(ScreenshotRect(0.0, 20.0, 380.0, 780.0), model.project.crop)
    }

    @Test
    fun aChosenShapeIsKeptWhileCropping() {
        model.choose(Tool.CROP)
        model.cropTo(1.0)
        assertEquals(ScreenshotRect(0.0, 200.0, 400.0, 400.0), model.project.crop)

        model.stroke(at(400.0, 600.0), at(300.0, 560.0))

        val crop = checkNotNull(model.project.crop)
        assertEquals(crop.width, crop.height, 1.0)
    }

    @Test
    fun theStatusBarIsCutAtTheHeightTheCaptureMeasured() {
        val captured = editor(ScreenshotProject("c", 400, 800, insets = ScreenInsets(200, 400, 16)))

        val cut = checkNotNull(captured.withoutStatusBar)
        captured.cropTo(cut)

        assertEquals(ScreenshotRect(0.0, 32.0, 400.0, 768.0), captured.project.crop)
        assertNull(captured.withoutStatusBar)
        assertNull(captured.withoutNavigationBar)
    }

    @Test
    fun aHighlightTakesTheHeightOfTheWritingUnderIt() {
        val paper = Rgb(0xFF, 0xFF, 0xFF).argb
        val ink = Rgb(0x11, 0x11, 0x11).argb
        val pixels =
            IntArray(400 * 800) {
                val x = it % 400
                val y = it / 400
                if (y in 200 until 214 && x in 40 until 300 && x % 9 < 5) ink else paper
            }
        val map = PictureScanner(400, 800).apply { add(pixels, 800) }.finish()
        val editor =
            ScreenshotEditorModel(
                ScreenshotProject("words", 400, 800),
                map,
                onChange = {},
                measureText = { _, _ -> 0.0 to 0.0 },
            )
        editor.choose(Tool.DRAW)
        editor.choose(MarkKind.HIGHLIGHTER)

        editor.stroke(at(60.0, 204.0), at(160.0, 211.0), at(240.0, 203.0))

        val strip = editor.project.annotations.single().bounds
        assertTrue("$strip", strip.y in 192.0..200.0 && strip.bottom in 214.0..222.0)
        assertEquals(60.0, strip.x, 0.0)
        assertEquals(240.0, strip.right, 0.0)
        editor.undo()
        editor.tap(at(100.0, 206.0), REACH)
        assertNotNull(editor.selected)
    }

    @Test
    fun everyKindCanBeAddedWithoutDrawingIt() {
        for (kind in MarkKind.entries) {
            val editor = editor(ScreenshotProject("s", 400, 800))
            editor.choose(Tool.of(kind))
            editor.choose(kind)

            editor.addInMiddle()
            if (kind == MarkKind.TEXT) {
                editor.type("Here")
                editor.finishText()
            }

            val mark = editor.project.annotations.single()
            assertEquals(kind, mark.kind)
            assertTrue("$kind", mark.bounds.width > 20.0)
            editor.nudge(mark.id, 10.0, 0.0)
            assertEquals(
                mark.bounds.x + 10.0,
                editor.project.annotations.single().bounds.x,
                1e-6,
            )
        }
    }

    @Test
    fun theLastToolIsReadyNextTimeAndCropAndFrameAreNot() {
        model.choose(Tool.STEP)
        model.choose(Tool.FRAME)

        assertEquals(Tool.STEP, tastes.last().tool)
        assertEquals(Tool.STEP, editor(ScreenshotProject("n", 400, 800), tastes.last()).tool)
    }

    @Test
    fun theEndOfALongPageComesToTheFinger() {
        val page = editor(ScreenshotProject("p", 400, 12_000))
        page.choose(Tool.CROP)

        page.pull(BoxHandle(0, 1), at(200.0, 3000.0))
        assertEquals(3000.0, page.project.visible.bottom, 1.0)
        page.drag(at(200.0, 3400.0), 0.0)
        page.release()

        assertEquals(ScreenshotRect(0.0, 0.0, 400.0, 3400.0), page.project.crop)
        assertEquals(EditName(Edit.CROP), page.undo())
        assertNull(page.project.crop)
    }

    private companion object {
        const val REACH = 8.0
    }
}
