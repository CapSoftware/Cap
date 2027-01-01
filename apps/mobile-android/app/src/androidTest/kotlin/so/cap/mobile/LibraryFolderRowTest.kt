package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Color
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.kit.Folder
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.home.LibraryFolderRow

class LibraryFolderRowTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @OptIn(ExperimentalComposeUiApi::class)
    @Test
    fun theRoundedFolderShowsItsKeyboardOutlineButNotOnPress() {
        lateinit var inputMode: InputModeManager
        var canvas = 0
        var panel = 0
        var focus = 0
        compose.setContent {
            inputMode = LocalInputModeManager.current
            CapTheme(darkTheme = true) {
                canvas = CapTheme.colors.canvas.toArgb()
                panel = CapTheme.colors.panel.toArgb()
                focus = CapTheme.colors.focus.toArgb()
                Column {
                    Box(
                        Modifier.testTag("frame")
                            .background(CapTheme.colors.canvas)
                            .padding(vertical = 12.dp)
                    ) {
                        LibraryFolderRow(
                            folder = Folder("launch", "Launch", parentId = null, videoCount = 4),
                            onOpen = {},
                        )
                    }
                    LibraryFolderRow(
                        folder = Folder("design", "Design", parentId = null, videoCount = 2),
                        onOpen = {},
                    )
                }
            }
        }
        val frame = compose.onNodeWithTag("frame")
        val row = compose.onNodeWithContentDescription("Launch folder, 4 Caps")
        val sibling = compose.onNodeWithContentDescription("Design folder, 2 Caps")
        val origin = frame.fetchSemanticsNode().boundsInRoot.topLeft
        val bounds = row.fetchSemanticsNode().boundsInRoot.translate(-origin)
        val left = bounds.left.roundToInt()
        val top = bounds.top.roundToInt()
        val middle = bounds.center.y.roundToInt()
        val centreX = bounds.center.x.roundToInt()
        val strokeY = with(compose.density) { (top - 5.5.dp.toPx()).toInt() }
        val gapY = with(compose.density) { (top - 2.dp.toPx()).toInt() }
        val cornerInset = with(compose.density) { 2.dp.toPx().toInt() }
        fun capture() = frame.captureToImage().asAndroidBitmap()
        fun checkFrame(image: Bitmap, outline: Int) {
            assertEquals("Focus stroke", outline, image.getPixel(centreX, strokeY))
            assertEquals("Clear gap", canvas, image.getPixel(centreX, gapY))
            assertEquals(
                "Rounded corner",
                canvas,
                image.getPixel(left + cornerInset, top + cornerInset),
            )
            assertEquals("Panel", panel, image.getPixel(centreX, top + 1))
        }

        row.assertIsNotFocused()
        sibling.assertIsDisplayed().assertIsNotFocused()
        val normal = capture()
        checkFrame(normal, canvas)

        compose.mainClock.autoAdvance = false
        row.performTouchInput { down(center) }
        compose.mainClock.advanceTimeBy(600L)
        val pressed = capture()
        row.performTouchInput { up() }
        compose.mainClock.autoAdvance = true
        checkFrame(pressed, canvas)
        assertTrue(
            "Press should dim the folder content",
            (left until centreX).any { x ->
                Color.red(pressed.getPixel(x, middle)) < Color.red(normal.getPixel(x, middle))
            },
        )

        compose.runOnIdle { inputMode.requestInputMode(InputMode.Keyboard) }
        row.requestFocus().assertIsFocused()
        sibling.assertIsNotFocused()
        checkFrame(capture(), focus)
        sibling.requestFocus().assertIsFocused()
        row.assertIsNotFocused()
        checkFrame(capture(), canvas)
    }
}
