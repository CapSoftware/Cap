package so.cap.mobile

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.click
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import androidx.compose.ui.unit.dp
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.designsystem.CapColorSwatch
import so.cap.mobile.designsystem.CapEditorToolItem
import so.cap.mobile.designsystem.CapScopeSegmentedControl
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTickSlider

class DesignSystemReviewTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun selectableControlsExposeTheirSelectedState() {
        compose.setContent {
            CapTheme {
                Column {
                    CapScopeSegmentedControl(
                        options = listOf("Yours", "Team", "Shared"),
                        selectedIndex = 1,
                        onSelected = {},
                    )
                    CapColorSwatch("Blue", selected = true, onClick = {})
                    CapEditorToolItem("Arrow", selected = true, onClick = {})
                }
            }
        }

        compose.onNode(hasText("Team") and isSelected()).assertIsSelected()
        compose
            .onNode(
                hasText("Team") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)
            )
            .assertExists()
        compose
            .onNode(
                hasText("Yours") and
                    SemanticsMatcher.expectValue(SemanticsProperties.Selected, false)
            )
            .assertExists()
        compose.onNode(hasContentDescription("Blue") and isSelected()).assertIsSelected()
        compose.onNode(hasText("Arrow") and isSelected()).assertIsSelected()
    }

    @Test
    fun verticalSwipeOverATickSliderScrollsItsParentWithoutChangingTheValue() {
        val sliderValue = mutableIntStateOf(6)
        lateinit var scrollState: androidx.compose.foundation.ScrollState
        compose.setContent {
            scrollState = rememberScrollState()
            CapTheme {
                Column(Modifier.fillMaxSize().verticalScroll(scrollState)) {
                    Spacer(Modifier.height(320.dp))
                    CapTickSlider(
                        label = "Width",
                        value = sliderValue.intValue,
                        range = 0..20,
                        onValueChange = { sliderValue.intValue = it },
                    )
                    Spacer(Modifier.height(1000.dp))
                }
            }
        }

        val slider =
            compose.onNode(SemanticsMatcher.keyIsDefined(SemanticsProperties.ProgressBarRangeInfo))
        slider.performTouchInput {
            swipe(center, center + Offset(0f, -320f), durationMillis = 300)
        }

        compose.runOnIdle {
            assertTrue("the parent scrolls", scrollState.value > 0)
            assertEquals(6, sliderValue.intValue)
        }
    }

    @Test
    fun tappingATickSliderSetsItsValue() {
        val sliderValue = mutableIntStateOf(6)
        compose.setContent {
            CapTheme {
                CapTickSlider(
                    label = "Width",
                    value = sliderValue.intValue,
                    range = 0..20,
                    onValueChange = { sliderValue.intValue = it },
                )
            }
        }

        compose
            .onNode(SemanticsMatcher.keyIsDefined(SemanticsProperties.ProgressBarRangeInfo))
            .performTouchInput {
                click(Offset(visibleSize.width * 0.8f, visibleSize.height / 2f))
            }

        compose.runOnIdle { assertEquals(16, sliderValue.intValue) }
    }

    @Test
    fun draggingATickSliderHorizontallySetsItsValue() {
        val sliderValue = mutableIntStateOf(6)
        compose.setContent {
            CapTheme {
                CapTickSlider(
                    label = "Width",
                    value = sliderValue.intValue,
                    range = 0..20,
                    onValueChange = { sliderValue.intValue = it },
                )
            }
        }

        compose
            .onNode(SemanticsMatcher.keyIsDefined(SemanticsProperties.ProgressBarRangeInfo))
            .performTouchInput {
                swipe(center, center + Offset(visibleSize.width * 0.3f, 0f), durationMillis = 300)
            }

        compose.runOnIdle { assertTrue(sliderValue.intValue > 6) }
    }

    @Test
    fun annotationSwatchesStayInsideAThreeSixtyDpGallery() {
        compose.setContent {
            CapTheme(darkTheme = true) {
                Box(Modifier.width(328.dp).testTag("samples")) { PanelSamples() }
            }
        }

        val panel = compose.onNodeWithTag("samples").fetchSemanticsNode().boundsInRoot
        val density =
            InstrumentationRegistry.getInstrumentation()
                .targetContext
                .resources
                .displayMetrics
                .density
        val fullWidth = 44f * density - 1f
        for (label in listOf("Blue", "Sky", "Yellow", "Orange", "Green", "White", "Black")) {
            val node = compose.onNode(hasContentDescription(label)).fetchSemanticsNode()
            val bounds = node.boundsInRoot
            assertTrue("$label starts outside the panel", bounds.left >= panel.left - 0.5f)
            assertTrue("$label ends outside the panel", bounds.right <= panel.right + 0.5f)
            assertTrue("$label is squeezed to ${node.size.width}px", node.size.width >= fullWidth)
        }
    }
}
