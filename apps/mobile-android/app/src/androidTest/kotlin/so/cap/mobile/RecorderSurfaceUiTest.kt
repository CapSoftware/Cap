package so.cap.mobile

import android.graphics.Bitmap
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.TextView
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.UiDevice
import java.time.Instant
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.kit.CapSummary
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.app.LatestCap
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.ActiveCapture
import so.cap.mobile.features.record.RecorderStart
import so.cap.mobile.features.record.RecorderSurfaceState
import so.cap.mobile.features.record.recorderSurfaceState
import so.cap.mobile.services.ModeChoice
import so.cap.mobile.services.RecorderSurfaceAvailability
import so.cap.mobile.services.RecorderWidget
import so.cap.mobile.services.WidgetLayout
import so.cap.mobile.services.WidgetShape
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
        UiDevice.getInstance(InstrumentationRegistry.getInstrumentation()).pressBack()
        compose.waitUntil { closed }
    }

    @Test
    fun recordingReplacesTheWidgetStartsAndTheyComeBackWhenIdle() {
        compose.runOnIdle {
            val context = compose.activity
            val row = WidgetShape(WidgetLayout.Row, starts = 3, details = true)
            fun widget(state: RecorderSurfaceState) =
                RecorderWidget(context, state, emptyList(), signedIn = true).views(row)
            val idle = recorderSurfaceState(emptyList(), RecorderLaunchMode.INSTANT.name)
            val root = widget(idle).apply(context, FrameLayout(context))
            val starts = root.requireViewById<View>(R.id.widget_starts)
            val live = root.requireViewById<View>(R.id.widget_progress)
            val instant = root.requireViewById<View>(R.id.widget_instant)
            assertEquals(View.VISIBLE, starts.visibility)
            assertEquals(View.GONE, live.visibility)
            assertEquals("Start Instant", instant.contentDescription.toString())
            assertTrue(instant.hasOnClickListeners())

            val capture =
                ActiveCapture(RecorderLaunchMode.STUDIO, true, 8000, System.currentTimeMillis())
            for (paused in listOf(false, true)) {
                val active = recorderSurfaceState(listOf(capture.copy(paused = paused)), null)
                widget(active).reapply(context, root)
                assertEquals(View.GONE, starts.visibility)
                assertEquals(View.VISIBLE, live.visibility)
                assertEquals(
                    if (paused) "Paused" else "Recording",
                    root.requireViewById<TextView>(R.id.widget_state).text.toString(),
                )
                assertEquals(
                    if (paused) "Resume" else "Pause",
                    root.requireViewById<TextView>(R.id.widget_pause).text.toString(),
                )
                assertTrue(root.requireViewById<View>(R.id.widget_stop).hasOnClickListeners())
            }
            assertEquals("00:08", root.requireViewById<TextView>(R.id.widget_clock).text.toString())

            widget(idle).reapply(context, root)
            assertEquals(View.VISIBLE, starts.visibility)
            assertEquals(View.GONE, live.visibility)
        }
    }

    @Test
    fun theWidgetCountsWithACancelOnlyWhenNothingElseHasOne() {
        compose.runOnIdle {
            val context = compose.activity
            fun widget(floats: Boolean, inMillis: Long, layout: WidgetLayout) =
                RecorderWidget(
                        context,
                        recorderSurfaceState(
                            emptyList(),
                            null,
                            RecorderStart(
                                RecorderLaunchMode.STUDIO,
                                System.currentTimeMillis() + inMillis,
                                floats,
                            ),
                        ),
                        emptyList(),
                        signedIn = true,
                    )
                    .views(WidgetShape(layout, starts = 2))
            for (layout in listOf(WidgetLayout.Row, WidgetLayout.Column)) {
                val root = widget(false, 60_000, layout).apply(context, FrameLayout(context))
                fun said() = root.requireViewById<TextView>(R.id.widget_counting)
                fun shown(id: Int) = root.requireViewById<View>(id).visibility == View.VISIBLE
                assertEquals("Starting in 60", said().text.toString())
                assertTrue(shown(R.id.widget_cancel))
                assertTrue(root.requireViewById<View>(R.id.widget_cancel).hasOnClickListeners())
                assertFalse(shown(R.id.widget_stop))
                assertFalse(shown(R.id.widget_clocks))

                widget(true, 60_000, layout).reapply(context, root)
                assertTrue(shown(R.id.widget_counting))
                assertFalse(shown(R.id.widget_cancel))
                assertFalse(shown(R.id.widget_stop))
                assertFalse(shown(R.id.widget_pause))

                widget(true, 0, layout).reapply(context, root)
                assertFalse(shown(R.id.widget_counting))
                assertTrue(shown(R.id.widget_clocks))
                assertEquals(
                    "00:00",
                    root.requireViewById<TextView>(R.id.widget_clock).text.toString(),
                )
            }
        }
    }

    @Test
    fun aCameraRecordingInsideCapOffersNoButtonsTheWidgetCannotKeep() {
        compose.runOnIdle {
            val context = compose.activity
            val capture =
                ActiveCapture(RecorderLaunchMode.INSTANT, false, 0, System.currentTimeMillis())
            val root =
                RecorderWidget(
                        context,
                        recorderSurfaceState(listOf(capture), null),
                        emptyList(),
                        signedIn = true,
                    )
                    .views(WidgetShape(WidgetLayout.Row, starts = 3))
                    .apply(context, FrameLayout(context))
            assertEquals(View.GONE, root.requireViewById<View>(R.id.widget_pause).visibility)
            assertEquals(View.GONE, root.requireViewById<View>(R.id.widget_stop).visibility)
        }
    }

    @Test
    fun theWidgetListsOnlyAsManyCapsAsFitAndEachCanBeCopied() {
        compose.runOnIdle {
            val context = compose.activity
            val caps = List(4) { LatestCap(cap("cap_$it", "Standup $it"), picture = null) }
            val idle = recorderSurfaceState(emptyList(), null)
            val shape = WidgetShape(WidgetLayout.Recents, starts = 3, details = true, caps = 2)
            val root =
                RecorderWidget(context, idle, caps, signedIn = true)
                    .views(shape)
                    .apply(context, FrameLayout(context))
            val rows = root.requireViewById<ViewGroup>(R.id.widget_caps)
            assertEquals(2, rows.childCount)
            assertEquals(
                "Copy the link to Standup 0",
                rows
                    .getChildAt(0)
                    .requireViewById<View>(R.id.widget_cap_copy)
                    .contentDescription
                    .toString(),
            )

            RecorderWidget(context, idle, emptyList(), signedIn = false)
                .views(shape)
                .reapply(context, root)
            assertEquals(View.GONE, rows.visibility)
            assertEquals(
                "Sign in to see your Caps here.",
                root.requireViewById<TextView>(R.id.widget_no_caps).text.toString(),
            )
        }
    }

    @Test
    fun aCapWithoutAPictureNeverShowsThePictureOfTheCapBeforeIt() {
        compose.runOnIdle {
            val context = compose.activity
            val idle = recorderSurfaceState(emptyList(), null)
            val shape = WidgetShape(WidgetLayout.Recents, starts = 3, details = true, caps = 1)
            val picture = Bitmap.createBitmap(72, 42, Bitmap.Config.ARGB_8888)
            val pictured = LatestCap(cap("cap_old", "Standup"), picture)
            val root =
                RecorderWidget(context, idle, listOf(pictured), signedIn = true)
                    .views(shape)
                    .apply(context, FrameLayout(context))
            val rows = root.requireViewById<ViewGroup>(R.id.widget_caps)
            fun shown() =
                rows.getChildAt(0).requireViewById<ImageView>(R.id.widget_cap_picture).drawable
            assertNotNull(shown())

            val newer = LatestCap(cap("cap_new", "Retro"), picture = null)
            RecorderWidget(context, idle, listOf(newer, pictured), signedIn = true)
                .views(shape)
                .reapply(context, root)
            assertEquals(
                "Retro",
                rows.getChildAt(0).requireViewById<TextView>(R.id.widget_cap_title).text.toString(),
            )
            assertNull(shown())
        }
    }

    private fun cap(id: String, title: String) =
        CapSummary(
            id = id,
            shareUrl = "https://cap.so/s/$id",
            title = title,
            createdAt = Instant.EPOCH,
            updatedAt = Instant.EPOCH,
            ownerId = null,
            durationSeconds = 61.0,
            thumbnailUrl = null,
            thumbnailCacheKey = null,
            folderId = null,
            isPublic = true,
            upload = null,
            ownedByCurrentUser = true,
        )
}
