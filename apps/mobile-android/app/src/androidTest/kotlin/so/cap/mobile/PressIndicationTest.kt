package so.cap.mobile

import android.graphics.Bitmap
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.designsystem.CapSwitch
import so.cap.mobile.designsystem.CapTheme

class PressIndicationTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun pressedControlsDrawNothingOutsideWhatTheyShow() {
        var background = 0
        compose.setContent {
            CapTheme(darkTheme = true) {
                background = MaterialTheme.colorScheme.background.toArgb()
                Surface(color = MaterialTheme.colorScheme.background) {
                    Row(Modifier.padding(24.dp)) {
                        CapSwitch(
                            checked = false,
                            onCheckedChange = {},
                            modifier = Modifier.testTag("switch"),
                        )
                        Box(
                            Modifier.testTag("pressable").size(44.dp).clickable {},
                            contentAlignment = Alignment.Center,
                        ) {
                            Box(Modifier.size(16.dp).background(CapTheme.colors.blue, CircleShape))
                        }
                    }
                }
            }
        }
        compose.mainClock.autoAdvance = false

        listOf("switch", "pressable").forEach { tag ->
            compose.onNodeWithTag(tag).performTouchInput { down(center) }
            compose.mainClock.advanceTimeBy(PRESS_HOLD_MILLIS)
            val pixels = compose.onNodeWithTag(tag).captureToImage().asAndroidBitmap()
            compose.onNodeWithTag(tag).performTouchInput { up() }
            compose.mainClock.advanceTimeBy(PRESS_HOLD_MILLIS)

            corners(pixels).forEach { pixel ->
                assertEquals("$tag corner while pressed", background, pixel)
            }
        }
    }

    @OptIn(ExperimentalComposeUiApi::class)
    @Test
    fun aSwitchReachedByKeyboardShowsThatItHasFocus() {
        var background = 0
        var focusColour = 0
        lateinit var inputMode: InputModeManager
        compose.setContent {
            inputMode = LocalInputModeManager.current
            CapTheme(darkTheme = true) {
                background = MaterialTheme.colorScheme.background.toArgb()
                focusColour = CapTheme.colors.focus.toArgb()
                Surface(color = MaterialTheme.colorScheme.background) {
                    Row(Modifier.padding(24.dp)) {
                        CapSwitch(
                            checked = true,
                            onCheckedChange = {},
                            modifier = Modifier.testTag("switch"),
                        )
                    }
                }
            }
        }
        val switch = compose.onNodeWithTag("switch")
        val borderY = with(compose.density) { 4.5.dp.toPx().toInt() }
        val gapY = with(compose.density) { 8.dp.toPx().toInt() }

        switch.assertIsNotFocused()
        val unfocused = switch.captureToImage().asAndroidBitmap()
        val centreX = unfocused.width / 2
        assertEquals("border without focus", background, unfocused.getPixel(centreX, borderY))

        compose.runOnIdle { inputMode.requestInputMode(InputMode.Keyboard) }
        switch.requestFocus()
        compose.waitForIdle()

        switch.assertIsFocused()
        val focused = switch.captureToImage().asAndroidBitmap()
        val border = focused.getPixel(centreX, borderY)
        assertTrue(
            "focused border is ${Integer.toHexString(border)}, not the focus colour",
            close(border, focusColour),
        )
        assertEquals("gap above the track", background, focused.getPixel(centreX, gapY))
    }

    private fun close(a: Int, b: Int): Boolean =
        listOf(16, 8, 0).all { shift -> abs((a shr shift and 0xFF) - (b shr shift and 0xFF)) <= 24 }

    private fun corners(bitmap: Bitmap): List<Int> {
        val inset = 2
        val right = bitmap.width - 1 - inset
        val bottom = bitmap.height - 1 - inset
        return listOf(
            bitmap.getPixel(inset, inset),
            bitmap.getPixel(right, inset),
            bitmap.getPixel(inset, bottom),
            bitmap.getPixel(right, bottom),
        )
    }

    private companion object {
        const val PRESS_HOLD_MILLIS = 600L
    }
}
