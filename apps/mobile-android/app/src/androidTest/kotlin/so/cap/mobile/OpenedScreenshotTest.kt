package so.cap.mobile

import android.app.Activity
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.view.ViewGroup
import android.view.ViewTreeObserver
import androidx.core.graphics.createBitmap
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.runner.lifecycle.ActivityLifecycleCallback
import androidx.test.runner.lifecycle.ActivityLifecycleMonitorRegistry
import androidx.test.runner.lifecycle.Stage
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.features.screenshot.ScreenshotDoorActivity
import so.cap.mobile.services.ScreenshotService

/** A screenshot opened from its notice is on the first frame Cap draws, with no page before it. */
@RunWith(AndroidJUnit4::class)
class OpenedScreenshotTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private lateinit var id: String

    @Before
    fun takeOne() {
        app.services.screenshotProjects.removeAll()
        id = taken()
    }

    private fun taken(): String {
        val picture = createBitmap(360, 800).apply { eraseColor(Color.MAGENTA) }
        return app.services.screenshotProjects
            .create(picture.width, picture.height) {
                picture.compress(Bitmap.CompressFormat.PNG, 100, it)
            }
            .id
    }

    @After
    fun signOut() {
        ScreenshotService.opened(id)
        app.services.vault.clear()
        app.services.screenshotProjects.removeAll()
    }

    @Test
    fun itIsOnTheFirstFrameWhenCapWasNotRunning() {
        FirstDrawn(Stage.CREATED).use { first ->
            ActivityScenario.launch<MainActivity>(cap(id)).use { assertEquals(id, first.page()) }
        }
    }

    @Test
    fun itIsOnTheFirstFrameWhenCapWasBehindAnotherApp() {
        ActivityScenario.launch<MainActivity>(cap(null)).use { scenario ->
            scenario.moveToState(Lifecycle.State.CREATED)
            FirstDrawn(Stage.RESTARTED).use { first ->
                app.startActivity(cap(id).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                assertEquals(id, first.page())
            }
        }
    }

    @Test
    fun itOpensOverAnotherOneThatWasLeftOpen() {
        val other = taken()
        FirstDrawn(Stage.CREATED, other).use { first ->
            ActivityScenario.launch<MainActivity>(cap(other)).use { scenario ->
                assertEquals(other, first.page())
                scenario.moveToState(Lifecycle.State.CREATED)
                FirstDrawn(Stage.RESTARTED).use { next ->
                    app.startActivity(cap(id).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                    assertEquals(id, next.page())
                }
            }
        }
    }

    @Test
    fun noOtherPageIsLaidOutWhenCapWasEndedInTheBackground() {
        ActivityScenario.launch<MainActivity>(cap(null)).use { scenario ->
            runBlocking {
                app.services.screenshotAhead.start(id)
                app.services.screenshotAhead.ready(id)
            }
            scenario.moveToState(Lifecycle.State.CREATED)
            // Android only lets go of a window it knows has stopped, and it knows that by the time
            // the next one is up.
            NextPage().use(NextPage::open)
            scenario.onActivity { assertEquals(true, it.releaseInstance()) }
            FirstLaidOut().use { first ->
                app.startActivity(cap(id).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                assertEquals(id, first.page())
            }
        }
    }

    @Test
    fun theDoorOpensItAndIsGone() {
        ActivityScenario.launch<MainActivity>(cap(null)).use { scenario ->
            scenario.moveToState(Lifecycle.State.CREATED)
            FirstDrawn(Stage.RESTARTED).use { first ->
                Doors().use { doors ->
                    app.startActivity(door())
                    assertEquals(id, first.page())
                    assertEquals(true, doors.closed())
                }
            }
        }
    }

    @Test
    fun theDoorIsNeverSeenOverCapItself() {
        ActivityScenario.launch<MainActivity>(cap(null)).use { scenario ->
            Doors().use { doors ->
                app.startActivity(door())
                assertEquals(false, doors.closed())
            }
            scenario.onActivity { assertEquals(false, it.isFinishing) }
        }
    }

    private fun door() =
        ScreenshotDoorActivity.intent(app, id).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

    /** Whether the door had anything on it by the time it was gone. */
    private class Doors : ActivityLifecycleCallback, AutoCloseable {
        private val opened = CompletableDeferred<Boolean>()

        init {
            ActivityLifecycleMonitorRegistry.getInstance().addLifecycleCallback(this)
        }

        fun closed(): Boolean = runBlocking { withTimeout(WAIT_MILLIS) { opened.await() } }

        override fun close() =
            ActivityLifecycleMonitorRegistry.getInstance().removeLifecycleCallback(this)

        override fun onActivityLifecycleChanged(activity: Activity, reached: Stage) {
            if (activity !is ScreenshotDoorActivity || reached != Stage.DESTROYED) return
            val content = activity.findViewById<ViewGroup>(android.R.id.content)
            opened.complete(content.childCount > 0)
        }
    }

    private fun cap(screenshot: String?) =
        Intent(app, MainActivity::class.java)
            .putExtra(LaunchArguments.API_BASE_URL, "http://localhost:4310")
            .putExtra(
                LaunchArguments.DEBUG_SESSION,
                "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
            )
            .putExtra(MainActivity.OPEN_SCREENSHOT, screenshot)

    /** Which page the window showed when it first drew after reaching [stage]. */
    private inner class FirstDrawn(private val stage: Stage, private val page: String = id) :
        ActivityLifecycleCallback, AutoCloseable {
        private val drawn = CompletableDeferred<String?>()
        private var watching = false

        init {
            ActivityLifecycleMonitorRegistry.getInstance().addLifecycleCallback(this)
        }

        fun page(): String? = runBlocking { withTimeout(WAIT_MILLIS) { drawn.await() } }

        override fun close() =
            ActivityLifecycleMonitorRegistry.getInstance().removeLifecycleCallback(this)

        override fun onActivityLifecycleChanged(activity: Activity, reached: Stage) {
            if (activity !is MainActivity || reached != stage || watching) return
            watching = true
            val root = activity.window.decorView
            root.viewTreeObserver.addOnDrawListener(
                object : ViewTreeObserver.OnDrawListener {
                    override fun onDraw() {
                        drawn.complete(page.takeIf(activity.firstFrame::shows))
                        root.post { root.viewTreeObserver.removeOnDrawListener(this) }
                    }
                }
            )
        }
    }

    private inner class NextPage : ActivityLifecycleCallback, AutoCloseable {
        private val up = CompletableDeferred<Unit>()

        init {
            ActivityLifecycleMonitorRegistry.getInstance().addLifecycleCallback(this)
        }

        fun open() {
            app.startActivity(
                Intent(app, DesignSystemTestActivity::class.java)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
            runBlocking { withTimeout(WAIT_MILLIS) { up.await() } }
        }

        override fun close() =
            ActivityLifecycleMonitorRegistry.getInstance().removeLifecycleCallback(this)

        override fun onActivityLifecycleChanged(activity: Activity, reached: Stage) {
            if (activity is DesignSystemTestActivity && reached == Stage.RESUMED) up.complete(Unit)
        }
    }

    /** Which page a new window had when it was first laid out, drawn or not. */
    private inner class FirstLaidOut : ActivityLifecycleCallback, AutoCloseable {
        private val laidOut = CompletableDeferred<String?>()

        init {
            ActivityLifecycleMonitorRegistry.getInstance().addLifecycleCallback(this)
        }

        fun page(): String? = runBlocking { withTimeout(WAIT_MILLIS) { laidOut.await() } }

        override fun close() =
            ActivityLifecycleMonitorRegistry.getInstance().removeLifecycleCallback(this)

        override fun onActivityLifecycleChanged(activity: Activity, reached: Stage) {
            if (activity !is MainActivity || reached != Stage.CREATED) return
            val root = activity.window.decorView
            root.viewTreeObserver.addOnPreDrawListener(
                object : ViewTreeObserver.OnPreDrawListener {
                    override fun onPreDraw(): Boolean {
                        root.viewTreeObserver.removeOnPreDrawListener(this)
                        laidOut.complete(id.takeIf(activity.firstFrame::shows))
                        return true
                    }
                }
            )
        }
    }

    private companion object {
        const val WAIT_MILLIS = 20_000L
    }
}
