package so.cap.mobile.baselineprofile

import androidx.benchmark.macro.junit4.BaselineProfileRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.baselineprofile.Journeys.awaitLibrary
import so.cap.mobile.baselineprofile.Journeys.freshHome
import so.cap.mobile.baselineprofile.Journeys.openFirstCap
import so.cap.mobile.baselineprofile.Journeys.openSettings
import so.cap.mobile.baselineprofile.Journeys.openStudioMode
import so.cap.mobile.baselineprofile.Journeys.returnHome
import so.cap.mobile.baselineprofile.Journeys.scrollLibrary
import so.cap.mobile.baselineprofile.Journeys.switchModes
import so.cap.mobile.baselineprofile.Journeys.tapLibrary
import so.cap.mobile.baselineprofile.Journeys.tapResume

@RunWith(AndroidJUnit4::class)
class BaselineProfileGenerator {
    @get:Rule val rule = BaselineProfileRule()

    @Test
    fun startup() =
        rule.collect(packageName = Journeys.target, includeInStartupProfile = true) { freshHome() }

    @Test
    fun journeys() =
        rule.collect(packageName = Journeys.target, maxIterations = 4) {
            freshHome()
            switchModes()
            tapLibrary()
            awaitLibrary()
            scrollLibrary()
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
