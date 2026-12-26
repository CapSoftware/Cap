package so.cap.mobile

import android.view.View
import android.widget.FrameLayout
import android.widget.TextView
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.ActiveCapture
import so.cap.mobile.features.record.recorderSurfaceState
import so.cap.mobile.services.ModeChoice
import so.cap.mobile.services.RecorderSurfaceAvailability
import so.cap.mobile.services.RecorderWidgetProvider
import so.cap.mobile.services.title

class RecorderSurfaceUiTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun thePickerWaitsForDoneEvenInAShortWindowWithLargeText() {
        var choice: RecorderLaunchMode? = null
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(density.density, 2f)) {
                CapTheme(darkTheme = true) {
                    Box(Modifier.size(320.dp, 320.dp)) {
                        ModeChoice(current = null, onBack = {}) { choice = it }
                    }
                }
            }
        }
        val instant = compose.onNodeWithText("Instant")
        instant.performScrollTo()
        instant.assertIsSelected()
        val target = RecorderSurfaceAvailability.modes().last()
        val row = compose.onNodeWithText(compose.activity.getString(target.title))
        row.performScrollTo()
        row.performClick()
        row.assertIsSelected()
        compose.runOnIdle { assertNull(choice) }
        compose.onNodeWithText("Done").assertIsDisplayed().performClick()
        compose.runOnIdle { assertEquals(target, choice) }
    }

    @Test
    fun backDiscardsThePendingChoice() {
        var closed = false
        compose.setContent {
            CapTheme {
                ModeChoice(RecorderLaunchMode.INSTANT, onBack = { closed = true }) {
                    error("Back must not choose a mode")
                }
            }
        }
        compose.onNodeWithText("Instant").performClick()
        compose.onNodeWithContentDescription("Back").performClick()
        compose.runOnIdle { assertTrue(closed) }
    }

    @Test
    fun resizingAndRecordingReplaceTheWidgetActionsAndRestoreThemWhenIdle() {
        compose.runOnIdle {
            val context = compose.activity
            val idle = recorderSurfaceState(emptyList(), RecorderLaunchMode.INSTANT.name)
            val root =
                RecorderWidgetProvider.views(context, idle, 96).apply(context, FrameLayout(context))
            val modes = root.requireViewById<View>(R.id.widget_modes)
            val shortcuts = root.requireViewById<View>(R.id.widget_shortcuts)
            val action = root.requireViewById<View>(R.id.widget_record)
            assertEquals(View.GONE, modes.visibility)
            assertEquals("Start Instant", action.contentDescription.toString())

            RecorderWidgetProvider.views(context, idle, 176).reapply(context, root)
            assertEquals(View.VISIBLE, modes.visibility)
            assertEquals(View.GONE, shortcuts.visibility)
            assertEquals(
                if (RecorderSurfaceAvailability.available(RecorderLaunchMode.STUDIO)) View.VISIBLE
                else View.GONE,
                root.requireViewById<View>(R.id.widget_mode_studio).visibility,
            )

            val capture =
                ActiveCapture(RecorderLaunchMode.INSTANT, true, 8000, System.currentTimeMillis())
            for (paused in listOf(false, true)) {
                val active = recorderSurfaceState(listOf(capture.copy(paused = paused)), null)
                RecorderWidgetProvider.views(context, active, 352).reapply(context, root)
                assertEquals(View.GONE, modes.visibility)
                assertEquals(View.GONE, shortcuts.visibility)
                assertEquals("Open recorder", action.contentDescription.toString())
                assertEquals(
                    if (paused) "Paused" else "Recording",
                    root.requireViewById<TextView>(R.id.widget_state).text.toString(),
                )
            }
            assertEquals("0:08", root.requireViewById<TextView>(R.id.widget_clock).text.toString())
            RecorderWidgetProvider.views(context, idle, 352).reapply(context, root)
            assertEquals(View.VISIBLE, modes.visibility)
            assertEquals(View.VISIBLE, shortcuts.visibility)
            assertEquals("Start Instant", action.contentDescription.toString())
        }
    }
}
