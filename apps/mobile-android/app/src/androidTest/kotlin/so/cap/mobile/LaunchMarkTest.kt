package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The ring flies from the splash only to a screen that says where its mark is: sign-in does, the
 * recorder clears the splash at once.
 */
@RunWith(AndroidJUnit4::class)
class LaunchMarkTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture = "http://localhost:4310"

    @Test
    fun theSignInScreenGivesTheRingAPlace() {
        assertNotNull(placeForTheRing(session = null))
    }

    @Test
    fun theRecorderKeepsNobodyWaitingForTheRing() {
        assertNull(placeForTheRing(session = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"))
    }

    private fun placeForTheRing(session: String?): Rect? {
        val launch =
            Intent(app, MainActivity::class.java)
                .putExtra(LaunchArguments.API_BASE_URL, fixture)
                .putExtra(LaunchArguments.DEBUG_SESSION, session)
        return ActivityScenario.launch<MainActivity>(launch).use { scenario ->
            compose.waitForIdle()
            var place: Rect? = null
            scenario.onActivity { place = it.launchMark.ring }
            place
        }
    }
}
