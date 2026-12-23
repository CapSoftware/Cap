package so.cap.mobile

import android.Manifest
import android.content.Intent
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class MainShellTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture =
        InstrumentationRegistry.getArguments().getString("capFixtureUrl") ?: "http://localhost:4310"
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun startSignedIn() {
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, fixture)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
    }

    @After
    fun signOut() {
        scenario.close()
        app.services.vault.clear()
    }

    private fun accountButton() = compose.onNode(hasContentDescription("Account and settings"))

    private fun libraryButton() = compose.onNode(hasContentDescription("Open the library"))

    private fun settingsTitle() = compose.onNode(hasText("Settings") and isHeading())

    private fun libraryTitle() = compose.onNode(hasText("My Caps") and isHeading())

    @Test
    fun theAppStartsOnTheRecorderHome() {
        accountButton().assertIsDisplayed()
        libraryButton().assertIsDisplayed()
    }

    @Test
    fun theAvatarOpensSettingsAndBackReturnsToTheRecorder() {
        accountButton().performClick()
        settingsTitle().assertIsDisplayed()
        accountButton().assertDoesNotExist()

        Espresso.pressBack()

        accountButton().assertIsDisplayed()
        settingsTitle().assertDoesNotExist()
    }

    @Test
    fun theThumbnailOpensTheLibraryAndItsChevronClosesIt() {
        libraryButton().performClick()
        libraryTitle().assertIsDisplayed()
        libraryButton().assertDoesNotExist()

        compose.onNode(hasContentDescription("Close")).performClick()

        accountButton().assertIsDisplayed()
        libraryTitle().assertDoesNotExist()
    }

    @Test
    fun backFromTheLibraryReturnsToTheRecorder() {
        libraryButton().performClick()
        libraryTitle().assertIsDisplayed()

        Espresso.pressBack()

        libraryTitle().assertDoesNotExist()
        accountButton().assertIsDisplayed()
    }

    @Test
    fun theRecorderStaysUnderneathSettings() {
        libraryButton().performClick()
        libraryTitle().assertIsDisplayed()

        Espresso.pressBack()
        accountButton().performClick()
        settingsTitle().assertIsDisplayed()

        Espresso.pressBack()

        accountButton().assertIsDisplayed()
    }
}
