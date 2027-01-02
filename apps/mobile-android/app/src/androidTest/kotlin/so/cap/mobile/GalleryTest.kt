package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.filter
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDisplayed
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAncestors
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.TextLayoutResult
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlin.math.abs
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class GalleryTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val hasLabel =
        SemanticsMatcher("has text or a content description") { node ->
            node.config.getOrNull(SemanticsProperties.Text).orEmpty().any { it.isNotEmpty() } ||
                SemanticsProperties.ContentDescription in node.config
        }

    @Test
    fun everyComponentRendersInLight() = everyComponentRenders(theme = "light", fontScale = 1f)

    @Test fun everyComponentRendersInDark() = everyComponentRenders(theme = "dark", fontScale = 1f)

    @Test
    fun everyComponentRendersAtFontScaleTwo() =
        everyComponentRenders(theme = "light", fontScale = 2f)

    private fun everyComponentRenders(theme: String, fontScale: Float) {
        val intent =
            Intent(ApplicationProvider.getApplicationContext(), GalleryActivity::class.java)
                .putExtra(GalleryActivity.EXTRA_THEME, theme)
                .putExtra(GalleryActivity.EXTRA_FONT_SCALE, fontScale)
        ActivityScenario.launch<GalleryActivity>(intent).use {
            val listed = GallerySection.entries.filterNot { it.fullScreen }
            for (section in listed) {
                compose.onNodeWithTag(section.name).assertExists()
            }

            val scrolled = compose.onAllNodes(hasLabel and hasAnyAncestor(hasScrollAction()), true)
            val count = scrolled.fetchSemanticsNodes().size
            assertTrue("the gallery shows its components", count > listed.size)
            for (index in 0 until count) {
                scrolled[index].reveal().assertIsNotClipped()
            }

            compose.onNode(hasText("Success"), true).performScrollTo().performClick()
            compose.onNode(hasText("Link copied"), true).assertIsNotClipped()
        }
    }

    // performScrollTo moves only the nearest scroller, and a row of tabs has one of its own.
    private fun SemanticsNodeInteraction.reveal(): SemanticsNodeInteraction {
        val nested = onAncestors().filter(hasScrollAction() and hasAnyAncestor(hasScrollAction()))
        if (nested.fetchSemanticsNodes().isNotEmpty()) nested[0].performScrollTo()
        return performScrollTo()
    }

    private fun SemanticsNodeInteraction.assertIsNotClipped() {
        val node = fetchSemanticsNode()
        val name = node.describe()
        assertTrue("$name is not displayed: ${node.boundsInRoot} ${node.size}", isDisplayed())
        val visible = node.boundsInRoot
        assertTrue("$name is clipped horizontally", abs(visible.width - node.size.width) <= 1f)
        assertTrue("$name is clipped vertically", abs(visible.height - node.size.height) <= 1f)
        val layouts = mutableListOf<TextLayoutResult>()
        node.config.getOrNull(SemanticsActions.GetTextLayoutResult)?.action?.invoke(layouts)
        // This layout is measured at the node's widest allowed width and always wraps, so its
        // didOverflowWidth is true for any label narrower than its row. Text that runs past its
        // box without wrapping shows up here as a layout taller than the node.
        for (layout in layouts) {
            val lost = layout.multiParagraph.height - layout.size.height
            assertTrue(
                "$name loses $lost px",
                !layout.multiParagraph.didExceedMaxLines && lost <= 1f,
            )
            val truncated = (0 until layout.lineCount).any(layout::isLineEllipsized)
            assertFalse("$name is truncated", truncated)
        }
    }

    private fun SemanticsNode.describe(): String {
        val text = config.getOrNull(SemanticsProperties.Text)?.joinToString { it.text }
        val description = config.getOrNull(SemanticsProperties.ContentDescription)?.joinToString()
        return "\"${text ?: description}\""
    }

    @Test
    fun componentsCarryAccessibilityLabels() {
        val intent =
            Intent(ApplicationProvider.getApplicationContext(), GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use {
            val labels =
                compose
                    .onAllNodes(
                        SemanticsMatcher.keyIsDefined(SemanticsProperties.ContentDescription),
                        true,
                    )
                    .fetchSemanticsNodes()
                    .flatMap { it.config[SemanticsProperties.ContentDescription] }
            val expected =
                listOf(
                    "Continue with Google, loading",
                    "Error: That code didn't work. Check it and try again.",
                    "1200 views",
                    "Duration 12:34",
                    "Duration 0:42",
                    "Loading Caps",
                    "Views over time",
                )
            assertTrue(
                "missing accessibility labels from $labels",
                labels.containsAll(expected),
            )
        }
    }
}
