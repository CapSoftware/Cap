package so.cap.mobile.baselineprofile

import androidx.benchmark.macro.MacrobenchmarkScope
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlin.time.Duration.Companion.minutes
import kotlin.time.TimeSource
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.baselineprofile.Journeys.awaitLibrary
import so.cap.mobile.baselineprofile.Journeys.launchApp
import so.cap.mobile.baselineprofile.Journeys.openFirstCap
import so.cap.mobile.baselineprofile.Journeys.openSettings
import so.cap.mobile.baselineprofile.Journeys.openStudioMode
import so.cap.mobile.baselineprofile.Journeys.returnHome
import so.cap.mobile.baselineprofile.Journeys.scrollLibrary
import so.cap.mobile.baselineprofile.Journeys.switchModes
import so.cap.mobile.baselineprofile.Journeys.tapLibrary
import so.cap.mobile.baselineprofile.Journeys.tapResume

/** Walks the app for three minutes and leaves it open on home, for `perf memory` to weigh. */
@RunWith(AndroidJUnit4::class)
class MemoryTour {
    @Test
    fun threeMinutes() {
        val end = TimeSource.Monotonic.markNow() + 3.minutes
        with(MacrobenchmarkScope(Journeys.target, launchWithClearTask = false)) {
            launchApp()
            while (end.hasNotPassedNow()) {
                switchModes()
                tapLibrary()
                awaitLibrary()
                scrollLibrary(downs = 8, ups = 8)
                returnHome()
                tapLibrary()
                awaitLibrary()
                openFirstCap()
                returnHome()
                openSettings()
                returnHome()
                openStudioMode()
                tapResume()
                device.waitForIdle()
                returnHome()
            }
        }
    }
}
