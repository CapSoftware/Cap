package so.cap.mobile.baselineprofile

import android.content.Intent
import android.graphics.Point
import android.os.Trace
import androidx.benchmark.macro.MacrobenchmarkScope
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.BySelector
import androidx.test.uiautomator.Direction
import androidx.test.uiautomator.UiObject2
import androidx.test.uiautomator.Until

/** The parts of a signed-in session that the benchmarks time and the profiles are recorded from. */
internal object Journeys {
    private val arguments = InstrumentationRegistry.getArguments()

    val target: String = arguments.getString("targetAppId") ?: "so.cap.mobile.benchmark"

    private const val CONTENT_TIMEOUT = 15_000L

    const val TAP = "cap:tap"

    fun iterations(default: Int): Int = arguments.getString("capIterations")?.toInt() ?: default

    // Tags come first because they survive a redesign. The words are the fallback.
    private val library = listOf(By.res("recorder-library"), By.desc("Library"), By.text("Library"))
    private val list = listOf(By.res("library"), By.scrollable(true))
    private val firstCap = listOf(By.textStartsWith("Product update:"))
    private val settings = listOf(By.desc("Settings"), By.descContains("ettings"))
    private val resume =
        listOf(By.res("studio-resume"), By.textStartsWith("Continue"), By.textStartsWith("Resume"))

    private val resumeScreenshot =
        listOf(By.res("screenshot-resume"), By.textStartsWith("Continue your last screenshot"))

    private fun mode(id: String, title: String) =
        listOf(By.res("recorder-dial-label-$id"), By.desc(title), By.text(title))

    val instant = mode("INSTANT", "Instant")
    val studio = mode("STUDIO", "Studio")
    val screenshot = mode("SCREENSHOT", "Screenshot")

    fun MacrobenchmarkScope.launchApp() {
        startActivityAndWait(
            Intent(Intent.ACTION_MAIN)
                .addCategory(Intent.CATEGORY_LAUNCHER)
                .setClassName(target, "so.cap.mobile.MainActivity")
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
    }

    fun MacrobenchmarkScope.find(selectors: List<BySelector>): UiObject2 {
        val deadline = System.nanoTime() + CONTENT_TIMEOUT * 1_000_000
        do {
            selectors.firstNotNullOfOrNull(device::findObject)?.let {
                return it
            }
            device.waitForIdle()
        } while (System.nanoTime() < deadline)
        val shown =
            device.findObjects(By.pkg(target)).mapNotNull { it.text ?: it.contentDescription }
        error("None of $selectors is on screen. On screen: $shown")
    }

    fun MacrobenchmarkScope.tap(selectors: List<BySelector>, mark: String = TAP) {
        val at: Point = find(selectors).visibleCenter
        Trace.beginSection(mark)
        try {
            device.click(at.x, at.y)
        } finally {
            Trace.endSection()
        }
    }

    fun MacrobenchmarkScope.freshHome() {
        killProcess()
        launchApp()
        find(library)
        device.waitForIdle()
    }

    fun MacrobenchmarkScope.tapLibrary() = tap(library)

    fun MacrobenchmarkScope.awaitLibrary() {
        find(firstCap)
        device.waitForIdle()
    }

    fun MacrobenchmarkScope.tapFirstCap() = tap(firstCap)

    fun MacrobenchmarkScope.scrollLibrary(downs: Int = 6, ups: Int = 2) {
        val bounds = find(list).visibleBounds
        val x = bounds.centerX()
        val low = bounds.top + bounds.height() * 4 / 5
        val high = bounds.top + bounds.height() / 5
        repeat(downs) {
            device.swipe(x, low, x, high, FLING_STEPS)
            device.waitForIdle()
        }
        repeat(ups) {
            device.swipe(x, high, x, low, FLING_STEPS)
            device.waitForIdle()
        }
    }

    fun MacrobenchmarkScope.scrollPage() {
        val bounds = find(listOf(By.scrollable(true))).visibleBounds
        val x = bounds.centerX()
        val low = bounds.top + bounds.height() * 4 / 5
        val high = bounds.top + bounds.height() * 2 / 5
        repeat(2) {
            device.swipe(x, low, x, high, FLING_STEPS)
            device.waitForIdle()
        }
        repeat(2) {
            device.swipe(x, high, x, low, FLING_STEPS)
            device.waitForIdle()
        }
    }

    fun MacrobenchmarkScope.switchModes() {
        listOf(studio, screenshot, instant).forEach {
            tap(it)
            device.waitForIdle()
        }
    }

    fun MacrobenchmarkScope.openStudioMode() {
        tap(studio)
        find(resume)
        device.waitForIdle()
    }

    fun MacrobenchmarkScope.tapResume() = tap(resume)

    fun MacrobenchmarkScope.tapSettings() = tap(settings, "cap:tap-settings")

    fun MacrobenchmarkScope.tapSettingsPage(page: SettingsPage) = tap(listOf(page.row), page.tap)

    fun MacrobenchmarkScope.openSettings() {
        tapSettings()
        device.waitForIdle()
        device.wait(Until.hasObject(By.scrollable(true)), CONTENT_TIMEOUT)
        device.findObject(By.scrollable(true))?.fling(Direction.DOWN)
        device.waitForIdle()
    }

    fun MacrobenchmarkScope.openSettingsPages() {
        tapSettings()
        listOf(SettingsPage.Organisation, SettingsPage.Recording).forEach {
            device.waitForIdle()
            tapSettingsPage(it)
            device.waitForIdle()
            device.pressBack()
        }
        device.waitForIdle()
    }

    fun MacrobenchmarkScope.openAnalytics() {
        tapSettings()
        device.waitForIdle()
        val row = By.text("Analytics")
        val bounds = find(listOf(By.scrollable(true))).visibleBounds
        repeat(4) {
            if (device.hasObject(row)) return@repeat
            val x = bounds.centerX()
            device.swipe(x, bounds.centerY(), x, bounds.top + bounds.height() / 5, 20)
            device.waitForIdle()
        }
        tap(listOf(row))
        listOf("30 days", "7 days").forEach {
            tap(listOf(By.text(it)))
            device.waitForIdle()
        }
        val chart = find(listOf(By.descStartsWith("Views over time"))).visibleBounds
        val y = chart.centerY()
        device.swipe(chart.left + chart.width() / 5, y, chart.centerX(), y, 40)
        device.waitForIdle()
        scrollPage()
    }

    /**
     * Opens the first Cap. A tap while the list still glides only stops it, so this waits first.
     */
    fun MacrobenchmarkScope.openFirstCap() {
        find(firstCap)
        device.waitForIdle()
        tapFirstCap()
        check(device.wait(Until.gone(By.res("library")), CONTENT_TIMEOUT)) { "The Cap didn't open" }
        device.waitForIdle()
    }

    /** Opens the editor of a Cap that is already shared, from the Cap's own page. */
    fun MacrobenchmarkScope.openCapEditor() {
        tap(listOf(By.desc("More options")))
        tap(listOf(By.text("Edit")))
        val timeline = find(listOf(By.res("editor-timeline"))).visibleBounds
        device.waitForIdle()
        val y = timeline.centerY()
        device.swipe(timeline.centerX(), y, timeline.left + timeline.width() / 5, y, 40)
        device.waitForIdle()
    }

    fun MacrobenchmarkScope.openScreenshotEditor() {
        tap(screenshot)
        tap(resumeScreenshot)
        find(listOf(By.res("screenshot-editor")))
        device.waitForIdle()
        listOf("arrow", "text", "draw").forEach {
            tap(listOf(By.res("screenshot-tool-$it")))
            device.waitForIdle()
        }
    }

    fun MacrobenchmarkScope.resumeStudio() {
        openStudioMode()
        tapResume()
        // Home stays in the tree while the editor opens over it.
        check(device.wait(Until.gone(By.res("recorder-library")), CONTENT_TIMEOUT)) {
            "The Studio project didn't open"
        }
        device.waitForIdle()
    }

    fun MacrobenchmarkScope.returnHome() {
        // The library's own title also reads "Library", so only the tag tells home apart.
        val home = By.res("recorder-library")
        repeat(MOST_BACKS) {
            if (device.hasObject(home)) return
            device.pressBack()
            // Pressing again while home is still sliding in would leave the app.
            if (device.wait(Until.hasObject(home), BACK_TIMEOUT)) return
        }
        find(library)
    }

    private const val FLING_STEPS = 8
    private const val MOST_BACKS = 4
    private const val BACK_TIMEOUT = 2_000L
}

/** A page that opens from the settings front page, with the marks of its tap and its content. */
internal enum class SettingsPage(val row: BySelector, private val id: String) {
    Profile(By.textContains("@"), "profile"),
    Organisation(By.text("Organisation"), "organisation"),
    Plan(By.text("Plan"), "plan"),
    Recording(By.text("Recording"), "recording"),
    Notifications(By.text("Notifications"), "notifications"),
    Captions(By.text("Captions"), "captions"),
    Storage(By.text("Storage"), "storage");

    val tap = "cap:tap-settings-$id"
    val content = "cap:settings-$id"
    val metric = "tapTo$name"
}
