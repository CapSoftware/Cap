package so.cap.mobile

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.settings.RecordingChoices
import so.cap.mobile.features.settings.SettingsPage

class RecordingChoicesTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun unavailableChoicesCannotChangeDefaultsAtCompactWidthAndDoubleTextSize() {
        var selected by mutableStateOf(RecordingDefaults())
        var rates by mutableStateOf(mapOf(720 to 60, 1080 to 30, 1440 to null))
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, fontScale = 2f)
            ) {
                CapTheme(darkTheme = true) {
                    Box(Modifier.width(320.dp)) {
                        SettingsPage("Recording defaults", {}) {
                            RecordingChoices(
                                selected,
                                rates,
                                { selected = selected.copy(quality = it) },
                                { selected = selected.copy(framesPerSecond = it) },
                            )
                        }
                    }
                }
            }
        }
        val high = compose.onNode(hasText("1440p") and isSelectable())
        val fast = compose.onNode(hasText("60") and isSelectable())
        high.performScrollTo().assertIsNotEnabled().performClick()
        fast.performScrollTo().assertIsNotEnabled().performClick()
        compose.runOnIdle { assertEquals(RecordingDefaults(), selected) }
        compose.onNode(hasText("30") and isSelectable()).assertIsSelected()
        compose.onNode(hasText("720p") and isSelectable()).performScrollTo().performClick()
        fast.performScrollTo().assertIsEnabled().assertIsSelected()
        compose.runOnIdle { rates = rates + (1440 to 30) }
        high.performScrollTo().assertIsEnabled().performClick()
        high.assertIsSelected()
        fast.assertIsNotEnabled()
        compose.onNode(hasText("30") and isSelectable()).performScrollTo().performClick()
        compose.runOnIdle {
            assertEquals(RecordingDefaults(quality = 1440, framesPerSecond = 30), selected)
        }
        compose.onNode(hasContentDescription("Back")).assertIsDisplayed()
        for (label in listOf("Video quality", "1440p", "Frames per second", "30")) {
            val node =
                compose
                    .onNode(hasText(label), useUnmergedTree = true)
                    .performScrollTo()
                    .assertIsDisplayed()
                    .fetchSemanticsNode()
            val layouts = mutableListOf<TextLayoutResult>()
            node.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts)
            val layout = layouts.single()
            assertFalse(layout.didOverflowHeight)
            assertFalse((0 until layout.lineCount).any(layout::isLineEllipsized))
        }
    }
}
