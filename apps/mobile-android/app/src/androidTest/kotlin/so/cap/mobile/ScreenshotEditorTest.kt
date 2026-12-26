package so.cap.mobile

import android.content.Intent
import android.graphics.Color
import android.view.InputDevice
import android.view.MotionEvent
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.click
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.pinch
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.swipe
import androidx.compose.ui.test.withKeyDown
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.toSize
import androidx.core.graphics.Insets
import androidx.core.graphics.createBitmap
import androidx.core.graphics.get
import androidx.core.graphics.set
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.Annotation
import so.cap.kit.AnnotationType
import so.cap.kit.LookKind
import so.cap.kit.MaskType
import so.cap.kit.ScreenshotProject
import so.cap.kit.Screenshots
import so.cap.mobile.features.screenshot.MarkKind
import so.cap.mobile.features.screenshot.STAGE_MARGIN
import so.cap.mobile.features.screenshot.ScreenshotEditorModel
import so.cap.mobile.features.screenshot.ScreenshotEditorScreen
import so.cap.mobile.features.screenshot.ScreenshotImages
import so.cap.mobile.features.screenshot.ScreenshotOutput
import so.cap.mobile.features.screenshot.ScreenshotScene
import so.cap.mobile.features.screenshot.ScreenshotSheets
import so.cap.mobile.features.screenshot.Tool
import so.cap.mobile.features.screenshot.renderScreenshot
import so.cap.mobile.features.screenshot.resting
import so.cap.mobile.features.screenshot.stageBehind
import so.cap.mobile.features.screenshot.wordsSize
import so.cap.mobile.features.studio.exportTextMeasurer

@RunWith(AndroidJUnit4::class)
class ScreenshotEditorTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private var shared = 0
    private var copied = 0
    private var safe = Insets.NONE

    private fun showing(
        images: ScreenshotImages =
            ScreenshotImages.of(createBitmap(1000, 1000).apply { eraseColor(Color.WHITE) }),
        annotations: List<Annotation> = emptyList(),
        widthDp: Int? = null,
        heightDp: Int? = null,
        fontScale: Float = 1f,
        sideways: Boolean = false,
        test: (ScreenshotEditorModel) -> Unit,
    ) {
        val text = exportTextMeasurer(app)
        val model =
            ScreenshotEditorModel(
                ScreenshotProject("shot", images.width, images.height, annotations = annotations),
                images.map,
                onChange = {},
                measureText = { mark, project -> wordsSize(text, mark, project) },
            )
        val output = ScreenshotOutput({ copied++ }, { shared++ }, {}, {})
        ActivityScenario.launch<GalleryActivity>(Intent(app, GalleryActivity::class.java)).use {
            scenario ->
            scenario.onActivity {
                it.setContent {
                    val window = LocalWindowInfo.current.containerSize
                    val density =
                        if (sideways) Density(window.width / 1280f) else LocalDensity.current
                    CompositionLocalProvider(
                        LocalDensity provides Density(density.density, fontScale)
                    ) {
                        Box(
                            Modifier.then(
                                    if (sideways) Modifier.size(1280.dp, 800.dp) else Modifier
                                )
                                .then(widthDp?.let { Modifier.width(it.dp) } ?: Modifier)
                                .then(heightDp?.let { Modifier.height(it.dp) } ?: Modifier)
                        ) {
                            ScreenshotEditorScreen(model, images, onClose = {}, output = output)
                        }
                    }
                }
            }
            compose.waitForIdle()
            scenario.onActivity {
                safe =
                    ViewCompat.getRootWindowInsets(it.window.decorView)!!.getInsets(
                        WindowInsetsCompat.Type.systemBars() or
                            WindowInsetsCompat.Type.displayCutout()
                    )
            }
            test(model)
        }
    }

    private val canvas
        get() = compose.onNodeWithTag("screenshot-canvas")

    private fun choose(tool: Tool) =
        compose
            .onNodeWithTag("screenshot-tool-${tool.name.lowercase()}")
            .performScrollTo()
            .performClick()
            .assertIsSelected()

    private fun draw(startX: Float, startY: Float, endX: Float, endY: Float) =
        canvas.performTouchInput {
            swipe(
                Offset(width * startX, height * startY),
                Offset(width * endX, height * endY),
                600,
            )
        }

    @Test
    fun aDragOnThePictureDrawsAnArrowAtOnceAndUndoSaysSo() = showing { model ->
        draw(0.2f, 0.2f, 0.7f, 0.5f)

        val arrow = compose.runOnIdle { model.project.annotations.single() }
        assertEquals(AnnotationType.ARROW, arrow.type)
        assertEquals(500.0, arrow.width, 12.0)
        assertEquals(300.0, arrow.height, 12.0)
        compose.onNodeWithContentDescription("Undo add arrow").performClick()
        compose.runOnIdle { assertTrue(model.project.annotations.isEmpty()) }
        compose.onNodeWithText("Undid: add arrow").assertExists()
        compose.onNodeWithContentDescription("Redo add arrow").performClick()
        compose.runOnIdle { assertEquals(arrow, model.project.annotations.single()) }
    }

    @Test
    fun copyAndShareAreOneTapAndTheToolsAreOneRow() =
        showing(widthDp = 412) {
            compose.onNodeWithTag("screenshot-copy").assertIsDisplayed().performClick()
            compose.onNodeWithTag("screenshot-share").assertIsDisplayed().performClick()
            assertEquals(1 to 1, copied to shared)
            val picture = canvas.fetchSemanticsNode().boundsInRoot
            val tools =
                Tool.entries.map { tool ->
                    val node =
                        compose
                            .onNodeWithTag("screenshot-tool-${tool.name.lowercase()}")
                            .assertIsDisplayed()
                            .assertHasClickAction()
                    if (tool == Tool.ARROW) node.assertIsSelected() else node.assertIsNotSelected()
                    node.fetchSemanticsNode().boundsInRoot
                }
            tools.zipWithNext { a, b ->
                assertEquals(a.top, b.top, 0f)
                assertTrue(a.right <= b.left + 1f)
            }
            assertTrue(tools.all { it.height >= 48f * density - 1f })
            assertTrue(picture.bottom <= tools.first().top)
            assertEquals(picture.width, picture.height, 2f)
        }

    @Test
    fun everyColourAndLookIsWholeOnANarrowPhone() =
        showing(
            ScreenshotImages.of(createBitmap(540, 1200).apply { eraseColor(Color.WHITE) }),
            widthDp = 360,
        ) {
            fun assertWhole(tag: String) {
                val node = compose.onNodeWithTag(tag).fetchSemanticsNode()
                assertEquals(tag, node.size.width.toFloat(), node.boundsInRoot.width, 0.5f)
            }
            for (index in Screenshots.COLORS.indices) assertWhole("screenshot-colour-$index")
            choose(Tool.FRAME)
            for (look in LookKind.entries) {
                assertWhole("screenshot-look-${look.name.lowercase()}")
            }
        }

    @Test
    fun everyToolIsReachableOnAShortNarrowScreenWithLargeText() =
        showing(widthDp = 320, heightDp = 480, fontScale = 2f) { model ->
            for (tool in Tool.entries) {
                choose(tool)
                compose.runOnIdle { assertEquals(tool, model.tool) }
            }
            compose.onNodeWithTag("screenshot-share").assertIsDisplayed()
            compose.onNodeWithTag("screenshot-copy").assertIsDisplayed()
        }

    @Test
    fun theColourOfAnArrowIsOneTapAndIsRememberedForTheNext() = showing { model ->
        draw(0.2f, 0.2f, 0.7f, 0.3f)
        compose.onNodeWithContentDescription("Orange").performScrollTo().performClick()
        draw(0.2f, 0.6f, 0.7f, 0.8f)

        compose.runOnIdle {
            assertEquals(
                listOf(Screenshots.COLORS[2], Screenshots.COLORS[2]),
                model.project.annotations.map { it.strokeColor },
            )
        }
    }

    @Test
    fun wordsAreTypedOnThePictureAndGrowUnderTwoFingers() = showing { model ->
        choose(Tool.TEXT)
        canvas.performTouchInput {
            down(Offset(width * 0.3f, height * 0.4f))
            up()
        }
        compose.onNodeWithTag("screenshot-text-field").performTextInput("Look here")
        canvas.performTouchInput {
            down(Offset(width * 0.8f, height * 0.9f))
            up()
        }
        val before = compose.runOnIdle { model.project.annotations.single() }
        assertEquals("Look here", before.text)
        val centre = before.bounds.centre

        canvas.performTouchInput {
            val at =
                Offset((centre.x / 1000 * width).toFloat(), (centre.y / 1000 * height).toFloat())
            down(0, at)
            moveBy(0, Offset(viewConfiguration.touchSlop + 4f, 0f))
            down(1, at + Offset(0f, 120f))
            repeat(10) { moveBy(1, Offset(0f, 14f)) }
            up(1)
            up(0)
        }

        val after = compose.runOnIdle { model.project.annotations.single() }
        assertTrue("${after.strokeWidth}", after.strokeWidth > before.strokeWidth * 1.4)
        assertEquals("Look here", after.text)
    }

    @OptIn(ExperimentalTestApi::class)
    @Test
    fun aKeyboardWorksOnThePictureAtOnceAndAgainAfterTyping() = showing { model ->
        draw(0.3f, 0.4f, 0.7f, 0.6f)
        compose.onRoot().performKeyInput { pressKey(Key.Delete) }
        compose.runOnIdle { assertTrue(model.project.annotations.isEmpty()) }

        choose(Tool.TEXT)
        canvas.performTouchInput { click(Offset(width * 0.3f, height * 0.4f)) }
        compose.onNodeWithTag("screenshot-text-field").performTextInput("Look here")
        canvas.performTouchInput { click(Offset(width * 0.8f, height * 0.9f)) }
        compose.runOnIdle { assertEquals(1, model.project.annotations.size) }
        compose.onRoot().performKeyInput {
            withKeyDown(Key.CtrlLeft) { pressKey(Key.Z) }
        }
        compose.runOnIdle { assertTrue(model.project.annotations.isEmpty()) }
    }

    @Test
    fun twoFingersZoomThePictureAndDrawNothing() = showing { model ->
        val before = canvas.fetchSemanticsNode().size.width

        canvas.performTouchInput {
            pinch(
                center + Offset(-60f, 0f),
                center + Offset(-240f, 0f),
                center + Offset(60f, 0f),
                center + Offset(240f, 0f),
            )
        }

        assertTrue(canvas.fetchSemanticsNode().size.width > before * 2)
        compose.runOnIdle { assertTrue(model.project.annotations.isEmpty()) }
    }

    @Test
    fun aMarkIsDeletedWithOneTapOnItsOwnButton() = showing { model ->
        draw(0.3f, 0.4f, 0.7f, 0.6f)

        compose.onNodeWithTag("screenshot-duplicate").performClick()
        compose.runOnIdle { assertEquals(2, model.project.annotations.size) }
        compose.onNodeWithTag("screenshot-delete").performClick()

        compose.runOnIdle { assertEquals(1, model.project.annotations.size) }
        compose.onNodeWithTag("screenshot-delete").assertDoesNotExist()
    }

    @Test
    fun theButtonsOfAMarkStayOffThePictureAndGoWhileAFingerIsDown() = showing { model ->
        draw(0.3f, 0.4f, 0.7f, 0.6f)

        val picture = canvas.fetchSemanticsNode().boundsInRoot
        for (tag in listOf("screenshot-duplicate", "screenshot-delete")) {
            val button = compose.onNodeWithTag(tag).fetchSemanticsNode().boundsInRoot
            assertFalse("$tag $button $picture", button.overlaps(picture))
        }
        canvas.performTouchInput { down(Offset(width * 0.5f, height * 0.5f)) }
        compose.onNodeWithTag("screenshot-delete").assertDoesNotExist()
        canvas.performTouchInput { up() }
        compose.runOnIdle { assertEquals(1, model.project.annotations.size) }
        compose.onNodeWithTag("screenshot-delete").assertIsDisplayed()
    }

    @Test
    fun aPictureThatStandsSmallIsShrunkWithoutLosingRows() = runBlocking {
        val stripes = createBitmap(400, 400)
        for (y in 0 until 400) for (x in 0 until 400) {
            stripes[x, y] = if (x % 2 == 0) Color.BLACK else Color.WHITE
        }
        val images = ScreenshotImages.of(stripes)
        assertEquals(0, images.halvings(0.5f))
        assertEquals(2, images.halvings(0.2f))

        images.halve(2)

        val small = images.onScreen(0.0, 400.0).single()
        assertEquals(100, small.bitmap.width)
        assertEquals(400, small.rows)
        for (x in 0 until 100) assertEquals(127.0, Color.red(small.bitmap[x, 50]).toDouble(), 2.0)
        images.halve(0)
        assertEquals(400, images.onScreen(0.0, 400.0).single().bitmap.width)
    }

    @Test
    fun aCropCornerFollowsTheFingerAndResets() = showing { model ->
        choose(Tool.CROP)

        draw(0.01f, 0.01f, 0.31f, 0.21f)

        val crop = checkNotNull(compose.runOnIdle { model.project.crop })
        assertEquals(300.0, crop.x, 12.0)
        assertEquals(200.0, crop.y, 12.0)
        assertEquals(1000.0, crop.right, 0.0)
        compose.onNodeWithText("Reset crop").performClick()
        compose.runOnIdle { assertNull(model.project.crop) }
    }

    @Test
    fun anyMarkCanBePlacedMovedAndDeletedWithoutTouchingThePicture() = showing { model ->
        choose(Tool.HIDE)

        act("screenshot-canvas", "Add blur in the middle")
        val placed = compose.runOnIdle { model.project.annotations.single() }
        val mark = hasContentDescription("Blur") and !hasText("Blur")
        val moved =
            compose.onAllNodes(mark).fetchSemanticsNodes().first {
                SemanticsActions.CustomActions in it.config
            }
        val actions = checkNotNull(moved.config.getOrNull(SemanticsActions.CustomActions))
        compose.runOnUiThread { actions.first { it.label == "Move right" }.action() }

        compose.runOnIdle {
            assertTrue(model.project.annotations.single().x > placed.x)
            actions.first { it.label.startsWith("Delete") }.action()
        }
        compose.runOnIdle { assertTrue(model.project.annotations.isEmpty()) }
    }

    private fun act(tag: String, label: String) {
        val node = compose.onNodeWithTag(tag).fetchSemanticsNode()
        val action =
            checkNotNull(node.config.getOrNull(SemanticsActions.CustomActions)).first {
                it.label == label
            }
        compose.runOnUiThread { action.action() }
        compose.waitForIdle()
    }

    @Test
    fun afterAPenAFingerOnlyMovesThePicture() = showing { model ->
        val bounds = canvas.fetchSemanticsNode().boundsInWindow
        fun swipe(tool: Int, from: Float, to: Float) {
            val start = android.os.SystemClock.uptimeMillis()
            for (step in 0..12) {
                val action =
                    when (step) {
                        0 -> MotionEvent.ACTION_DOWN
                        12 -> MotionEvent.ACTION_UP
                        else -> MotionEvent.ACTION_MOVE
                    }
                val at = from + (to - from) * step / 12
                val coordinates =
                    MotionEvent.PointerCoords().apply {
                        x = bounds.left + bounds.width * at
                        y = bounds.top + bounds.height * at
                        pressure = 1f
                        size = 1f
                    }
                val properties =
                    MotionEvent.PointerProperties().apply {
                        id = 0
                        toolType = tool
                    }
                val source =
                    if (tool == MotionEvent.TOOL_TYPE_FINGER) InputDevice.SOURCE_TOUCHSCREEN
                    else InputDevice.SOURCE_STYLUS
                val event =
                    MotionEvent.obtain(
                        start,
                        start + step * 16L,
                        action,
                        1,
                        arrayOf(properties),
                        arrayOf(coordinates),
                        0,
                        0,
                        1f,
                        1f,
                        0,
                        0,
                        source,
                        0,
                    )
                InstrumentationRegistry.getInstrumentation().sendPointerSync(event)
                event.recycle()
            }
            compose.waitForIdle()
        }

        swipe(MotionEvent.TOOL_TYPE_STYLUS, 0.2f, 0.5f)
        compose.runOnIdle { assertEquals(1, model.project.annotations.size) }
        compose.runOnIdle { model.select(null) }
        swipe(MotionEvent.TOOL_TYPE_FINGER, 0.6f, 0.9f)

        compose.runOnIdle { assertEquals(1, model.project.annotations.size) }
    }

    @Test
    fun whatIsOnTheScreenIsWhatIsInTheFile() {
        val side = (260 * density).roundToInt()
        val images = busy(side)
        showing(images, everyMark().map { it.scaled(side / 400.0) }, widthDp = room(side)) { model
            ->
            assertShown(model, images)
        }
    }

    // The screen paints again only what a changed mark covered and covers.
    @Test
    fun theScreenStaysTheFileWhileMarksComeMoveAndGo() {
        val side = (260 * density).roundToInt()
        val images = busy(side)
        val marks = everyMark().map { it.scaled(side / 400.0) }
        showing(images, marks, widthDp = room(side)) { model ->
            for (mark in marks) {
                compose.runOnIdle { model.nudge(mark.id, side * 0.06, side * 0.04) }
                assertShown(model, images)
            }
            compose.runOnIdle { model.delete("ring") }
            compose.runOnIdle { model.delete("spot") }
            compose.waitForIdle()
            assertShown(model, images)
            compose.runOnIdle { model.undo() }
            compose.runOnIdle { model.undo() }
            compose.runOnIdle { model.duplicate("mask") }
            compose.runOnIdle { model.select(null) }
            assertShown(model, images)
        }
    }

    @Test
    fun aMarkInHandIsDrawnOnItsOwnUnlessSomethingMixedInLiesOverIt() {
        val images = busy(400)
        val project = ScreenshotProject("shot", 400, 400)
        val scene = ScreenshotScene(project, images, null, exportTextMeasurer(app))
        val sheets = ScreenshotSheets(images)
        val marks = everyMark()
        fun alone(held: String, among: List<Annotation>): Boolean {
            sheets.show(scene.pieces(among), held, null, busy = true, faint = null, alpha = 1f)
            val alone = sheets.apart.isNotEmpty()
            sheets.show(scene.pieces(among), null, null, busy = false, faint = null, alpha = 1f)
            return alone
        }

        // A highlight lies over the spotlight, and the spotlight over everything covered.
        assertEquals(listOf("spot", "mask"), marks.map { it.id }.filterNot { alone(it, marks) })
        assertTrue(alone("mask", marks.filter { it.type != AnnotationType.SPOTLIGHT }))
        assertFalse(alone("gone", marks))
        sheets.release()
    }

    @Test
    fun aMarkStaysApartFromTheMomentItIsChosenUntilTheHandRests() {
        val images = busy(400)
        val scene =
            ScreenshotScene(
                ScreenshotProject("shot", 400, 400),
                images,
                null,
                exportTextMeasurer(app),
            )
        val sheets = ScreenshotSheets(images)
        fun arrow(id: String, y: Double) =
            Annotation(
                id = id,
                type = AnnotationType.ARROW,
                x = 40.0,
                y = y,
                width = 300.0,
                height = 60.0,
            )
        val below = arrow("below", 100.0)
        val above = arrow("above", 120.0)
        fun apart(marks: List<Annotation>, held: String?, chosen: String?, busy: Boolean) =
            sheets.run {
                show(scene.pieces(marks), held, chosen, busy, faint = null, alpha = 1f)
                apart
            }

        val two = listOf(below, above)
        assertEquals(listOf("above"), apart(two, null, "above", false))
        assertEquals(emptyList<String>(), apart(two, null, "below", false))
        assertEquals(listOf("below"), apart(two, "below", "below", true))
        apart(two, null, "above", false)
        val three = two + arrow("new", 140.0)
        assertEquals(listOf("above", "new"), apart(three, "new", "new", true))
        assertEquals(listOf("above", "new"), apart(three, null, "new", true))
        assertEquals(listOf("new"), apart(three, null, "new", false))
        sheets.release()
    }

    private fun room(side: Int) = ((side + 24 * density) / density).roundToInt()

    private fun busy(side: Int): ScreenshotImages {
        val bitmap = createBitmap(side, side)
        for (y in 0 until side) for (x in 0 until side) {
            bitmap[x, y] = Color.rgb(x * 255 / side, y * 255 / side, (x / 60 + y / 60) % 2 * 200)
        }
        return ScreenshotImages.of(bitmap)
    }

    private fun assertShown(model: ScreenshotEditorModel, images: ScreenshotImages) {
        val shown = canvas.captureToImage().asAndroidBitmap()
        val file = renderScreenshot(app, compose.runOnIdle { model.project }, images)
        assertEquals(images.width.toFloat(), shown.width.toFloat(), 1f)

        var far = 0
        val width = minOf(shown.width, file.width)
        val height = minOf(shown.height, file.height)
        for (y in 0 until height) for (x in 0 until width) {
            val a = shown[x, y]
            val b = file[x, y]
            if (listOf(16, 8, 0).any { abs((a shr it and 0xFF) - (b shr it and 0xFF)) > 40 }) far++
        }
        assertTrue("$far of ${width * height} pixels differ", far < width * height / 200)
    }

    @Test
    fun aMarkThatMovesLeavesEveryOtherAsItWasDrawn() {
        val images = busy(400)
        val marks = everyMark() + everyMark().map { it.moved(24.0, 16.0).copy(id = it.id + " 2") }
        val scene =
            ScreenshotScene(
                ScreenshotProject("shot", 400, 400),
                images,
                null,
                exportTextMeasurer(app),
            )
        val before = scene.pieces(marks).associate { it.id to it.made }

        for (held in marks) {
            val after = scene.pieces(marks.map { if (it === held) it.moved(9.0, 9.0) else it })
            val drawn = after.filter { it.made != before[it.id] }
            // A magnifier shows the covers below it.
            val expected = after.filter {
                it.holds(held.id) ||
                    held.type == AnnotationType.MASK &&
                        it.marks.first().type == AnnotationType.MAGNIFIER
            }
            assertEquals(expected.map { it.id }, drawn.map { it.id })
        }
    }

    @Test
    fun thePictureIsWhereTheDoorHasIt() {
        val images = ScreenshotImages.of(createBitmap(1080, 2400).apply { eraseColor(Color.WHITE) })
        showing(images, fontScale = 1f) {
            val picture = canvas.fetchSemanticsNode().boundsInRoot
            val editor = compose.onNodeWithTag("screenshot-editor").fetchSemanticsNode()
            val door = stageBehind(editor.size.toSize(), safe, density)
            val rest = resting(Rect(0f, 0f, 1080f, 2400f), door.size, STAGE_MARGIN.value * density)
            assertEquals(door.left + rest.x, picture.left, 1f)
            assertEquals(door.top + rest.y, picture.top, 1f)
            assertEquals(1080 * rest.scale, picture.width, 1f)
        }
    }

    @Test
    fun onATabletOnItsSideThePictureHasTheWholeHeight() {
        val images = ScreenshotImages.of(createBitmap(1080, 2400).apply { eraseColor(Color.WHITE) })
        showing(images, sideways = true) {
            fun box(tag: String) = compose.onNodeWithTag(tag).fetchSemanticsNode().boundsInRoot
            val picture = box("screenshot-canvas")
            assertTrue("$picture", picture.top < box("screenshot-share").bottom)
            assertTrue("$picture", picture.bottom > box("screenshot-tool-crop").bottom)
            choose(Tool.FRAME)
            for (tag in listOf("screenshot-share", "screenshot-tool-crop", "screenshot-look-sky")) {
                val control = compose.onNodeWithTag(tag).assertIsDisplayed().fetchSemanticsNode()
                assertTrue(tag, control.boundsInRoot.left >= picture.right)
            }
        }
    }

    @Test
    fun aLongPageKeepsItsPlaceWhenTheToolChanges() {
        val images = ScreenshotImages.of(createBitmap(200, 4000).apply { eraseColor(Color.WHITE) })
        val middle = Annotation("middle", AnnotationType.RECTANGLE, 40.0, 1980.0, 100.0, 40.0)
        showing(images, listOf(middle)) { model ->
            fun box() =
                compose.onNodeWithContentDescription("Box").fetchSemanticsNode().positionInRoot.y
            val stage = compose.onNodeWithTag("screenshot-editor").fetchSemanticsNode().size.height
            assertTrue(box() > stage)
            compose.onNodeWithTag("screenshot-rail").performTouchInput {
                down(center)
                moveBy(Offset(0f, viewConfiguration.touchSlop + 1f))
                moveBy(Offset(0f, (stage - 400 * density) / 2))
                up()
            }
            val before = box()
            assertTrue("$before is off a stage of $stage", before in 0f..stage.toFloat())

            choose(Tool.CROP)
            choose(Tool.FRAME)

            assertEquals(before, box(), 80 * density)
            compose.runOnIdle { assertEquals(Tool.FRAME, model.tool) }
        }
    }

    @Test
    fun aFingerScrollsALongPageUntilAToolIsPickedAndItsRailNeverDraws() {
        val images = ScreenshotImages.of(createBitmap(200, 4000).apply { eraseColor(Color.WHITE) })
        showing(images) { model ->
            fun top() =
                compose.onNodeWithTag("screenshot-canvas").fetchSemanticsNode().positionInRoot.y
            val editor = compose.onNodeWithTag("screenshot-editor")
            fun swipeUp() = editor.performTouchInput {
                swipe(center, Offset(centerX, height * 0.25f), 300)
            }
            compose.onNodeWithText("Swipe to scroll, or pick a tool").assertIsDisplayed()

            val opened = top()
            swipeUp()
            val scrolled = top()
            assertTrue("$opened to $scrolled", scrolled < opened - 100)

            choose(Tool.HIDE)
            compose.onNodeWithTag("screenshot-rail").performTouchInput {
                down(center)
                moveBy(Offset(-60f, 40f))
                moveBy(Offset(-60f, 40f))
                up()
            }
            assertTrue(top() < scrolled)
            compose.runOnIdle { assertTrue(model.project.annotations.isEmpty()) }

            editor.performTouchInput {
                swipe(Offset(width * 0.3f, centerY), Offset(width * 0.6f, height * 0.35f), 300)
            }
            compose.runOnIdle { assertEquals(1, model.project.annotations.size) }
        }
    }

    private fun everyMark(): List<Annotation> =
        listOf(
            Annotation("spot", AnnotationType.SPOTLIGHT, 20.0, 20.0, 360.0, 340.0),
            Annotation(
                "mask",
                AnnotationType.MASK,
                40.0,
                40.0,
                90.0,
                40.0,
                maskType = MaskType.PIXELATE,
            ),
            Annotation("band", AnnotationType.HIGHLIGHT, 40.0, 100.0, 120.0, 20.0),
            Annotation("arrow", AnnotationType.ARROW, 60.0, 300.0, 140.0, -90.0),
            Annotation("box", AnnotationType.RECTANGLE, 220.0, 40.0, 90.0, 60.0, rotation = 12.0),
            Annotation("ring", AnnotationType.CIRCLE, 240.0, 130.0, 80.0, 60.0),
            Annotation("line", AnnotationType.LINE, 60.0, 340.0, 200.0, 8.0),
            Annotation("step", AnnotationType.STEP, 330.0, 200.0, 30.0, 30.0),
            Annotation("lens", AnnotationType.MAGNIFIER, 230.0, 220.0, 90.0, 90.0),
            Annotation("words", AnnotationType.TEXT, 60.0, 150.0, 100.0, 30.0, text = "Here"),
        )

    private fun Annotation.scaled(by: Double): Annotation =
        copy(
            x = x * by,
            y = y * by,
            width = width * by,
            height = height * by,
            strokeWidth = strokeWidth * by,
        )

    private val density
        get() = app.resources.displayMetrics.density

    @Test
    fun theKindInHandDescribesTheSelectedMarkAndTheToolStays() = showing { model ->
        choose(Tool.SHAPE)
        draw(0.2f, 0.2f, 0.6f, 0.5f)
        compose.onNodeWithText("Circle").performClick()

        compose.runOnIdle {
            assertEquals(AnnotationType.CIRCLE, model.project.annotations.single().type)
        }
        choose(Tool.ARROW)
        compose.runOnIdle { assertEquals(MarkKind.ARROW, model.kind) }
        compose.onNode(hasTestTag("screenshot-kind-1")).assertDoesNotExist()
    }
}
