package so.cap.mobile

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.ModePicker
import so.cap.mobile.features.record.RecordSource

class ModePickerTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun theLabelsGrowWithTheirText() {
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, fontScale = 3f)
            ) {
                CapTheme { ModePicker(RecordSource.entries, RecordSource.CAMERA, onChoose = {}) }
            }
        }

        for (label in listOf("Camera", "Screen", "One app")) {
            val node = compose.onNode(hasText(label), useUnmergedTree = true).fetchSemanticsNode()
            val layouts = mutableListOf<TextLayoutResult>()
            node.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts)
            assertTrue("$label did not expose its text layout", layouts.isNotEmpty())
            val layout = layouts.single()
            assertFalse(
                "$label is clipped: ${layout.size.height} of ${layout.multiParagraph.height}",
                layout.didOverflowHeight,
            )
        }
    }
}
