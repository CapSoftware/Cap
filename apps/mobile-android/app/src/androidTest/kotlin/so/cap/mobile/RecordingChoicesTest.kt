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
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isPopup
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.espresso.Espresso
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.settings.RecordingChoices
import so.cap.mobile.features.settings.SettingsGroup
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
                        SettingsPage("Recording", {}) {
                            SettingsGroup {
                                RecordingChoices(
                                    selected,
                                    rates,
                                    { it * 50_000L },
                                    { selected = selected.copy(quality = it) },
                                    { selected = selected.copy(framesPerSecond = it) },
                                )
                            }
                        }
                    }
                }
            }
        }
        row("Quality").performScrollTo().performClick()
        option("1440p").assertIsNotEnabled().assert(hasText("This phone can't record this"))
        option("720p").assertIsEnabled()
        closeMenu()
        compose.onNode(hasText("Frame rate") and hasText("30 fps")).assertExists()
        row("Frame rate").performScrollTo().performClick()
        option("60 fps").assertIsNotEnabled().assert(hasText("Not at 1080p on this phone"))
        option("30 fps").assertIsSelected()
        closeMenu()
        compose.runOnIdle { assertEquals(RecordingDefaults(), selected) }

        row("Quality").performScrollTo().performClick()
        option("720p").performClick()
        compose.onNode(hasText("Frame rate") and hasText("60 fps")).assertExists()
        compose.runOnIdle { rates = rates + (1440 to 30) }
        row("Quality").performScrollTo().performClick()
        option("1440p").assertIsEnabled().performClick()
        row("Frame rate").performScrollTo().performClick()
        option("60 fps").assertIsNotEnabled()
        closeMenu()
        compose.runOnIdle { assertEquals(RecordingDefaults(quality = 1440), selected) }

        compose.onNode(hasContentDescription("Back")).assertIsDisplayed()
        for (label in listOf("Quality", "1440p", "Frame rate", "30 fps")) {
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

    private fun row(title: String) = compose.onNode(hasText(title) and hasClickAction())

    private fun option(label: String) =
        compose.onNode(hasText(label) and hasClickAction() and hasAnyAncestor(isPopup()))

    private fun closeMenu() {
        Espresso.pressBack()
        compose.waitForIdle()
    }
}
