package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.features.launch.LaunchFlight

/** The splash's ring lands on the first screen's own mark, in the time that screen gives it. */
@RunWith(AndroidJUnit4::class)
class LaunchMarkTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture = "http://localhost:4310"

    @Test
    fun signInIsIntroducedByTheRing() {
        assertEquals(LaunchFlight.Introduction, flightOfTheRing(session = null))
    }

    @Test
    fun theRecorderKeepsNobodyWaitingForTheRing() {
        val session = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"
        assertEquals(LaunchFlight.Return, flightOfTheRing(session))
    }

    private fun flightOfTheRing(session: String?): LaunchFlight? {
        val launch =
            Intent(app, MainActivity::class.java)
                .putExtra(LaunchArguments.API_BASE_URL, fixture)
                .putExtra(LaunchArguments.DEBUG_SESSION, session)
        return ActivityScenario.launch<MainActivity>(launch).use { scenario ->
            compose.waitForIdle()
            var flight: LaunchFlight? = null
            scenario.onActivity { flight = it.launchMark.landing?.flight }
            flight
        }
    }
}
