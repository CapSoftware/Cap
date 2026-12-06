package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.After
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.features.permissions.RuntimeAppPermission

@RunWith(AndroidJUnit4::class)
class FirstRunTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<DebugCapApplication>()
    private val fixture = "http://localhost:4310"
    private val session = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun forgetTheSession() {
        app.services.vault.clear()
        app.services.firstRun.reset()
        app.deniedRuntimePermissions = setOf(RuntimeAppPermission.Microphone)
    }

    @After
    fun closeTheApp() {
        if (::scenario.isInitialized) scenario.close()
        app.services.vault.clear()
        app.services.firstRun.reset()
        app.deniedRuntimePermissions = emptySet()
    }

    private fun launch() {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, fixture)
                    .putExtra(LaunchArguments.DEBUG_SESSION, session)
            )
        compose.waitForIdle()
    }

    @Test
    fun thePermissionCentreIsShownOnceAfterSigningIn() {
        launch()
        assertTrue(app.services.firstRun.completed())
        app.services.firstRun.setCompleted(false)
        scenario.recreate()
        compose.waitForIdle()

        compose.onNode(hasText("Allow what you'll use.")).assertIsDisplayed()
        compose.onNode(hasText("Show over other apps")).assertDoesNotExist()
        compose.onNode(hasText("Microphone")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Camera")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Notifications")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Screen capture")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Each time")).assertIsDisplayed()

        compose.onNode(hasText("Continue")).performScrollTo().performClick()

        compose.onNode(hasText("Caps") and isSelectable()).assertIsDisplayed()
        assertTrue(app.services.firstRun.completed())

        scenario.recreate()
        compose.waitForIdle()

        compose.onNode(hasText("Caps") and isSelectable()).assertIsDisplayed()
        compose.onNode(hasText("Allow what you'll use.")).assertDoesNotExist()
    }

    @Test
    fun askingForTheMicrophoneShowsTheContextSheet() {
        launch()
        assertTrue(app.services.firstRun.completed())
        app.services.firstRun.setCompleted(false)
        scenario.recreate()
        compose.waitForIdle()

        compose.onNode(hasText("Microphone")).performScrollTo()
        compose.onNode(hasContentDescription("Allow Microphone")).performScrollTo().performClick()

        compose.onNode(hasText("Turn on the microphone?")).assertIsDisplayed()
        compose
            .onNode(
                hasText(
                    "Cap records your voice with the screen. Nothing is heard until you press the shutter."
                )
            )
            .assertIsDisplayed()
        compose.onNode(hasText("Allow microphone")).assertIsDisplayed()
        compose.onNode(hasText("Not now")).assertIsDisplayed()

        compose.onNode(hasText("Not now")).performClick()

        compose.onNode(hasText("Turn on the microphone?")).assertDoesNotExist()
        assertFalse(app.services.firstRun.permissionAsked(android.Manifest.permission.RECORD_AUDIO))
    }
}
