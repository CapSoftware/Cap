package so.cap.mobile

import android.Manifest
import android.content.Intent
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.isSelectable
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

    private fun tab(title: String) = compose.onNode(hasText(title) and isSelectable())

    private fun pageTitle(title: String) = compose.onNode(hasText(title) and !isSelectable())

    private fun libraryTitle() = compose.onNode(hasText("Caps") and isHeading() and !isSelectable())

    @Test
    fun theAppStartsOnCaps() {
        tab("Caps").assertIsSelected()
        libraryTitle().assertIsDisplayed()
        tab("Record").assertIsNotSelected()
        tab("Analytics").assertIsNotSelected()
        tab("Settings").assertIsNotSelected()
    }

    @Test
    fun selectingATabShowsItsPage() {
        tab("Analytics").performClick()
        tab("Analytics").assertIsSelected()
        pageTitle("Analytics").assertIsDisplayed()

        tab("Settings").performClick()
        tab("Settings").assertIsSelected()
        pageTitle("Settings").assertIsDisplayed()

        tab("Caps").performClick()
        tab("Caps").assertIsSelected()
        libraryTitle().assertIsDisplayed()
    }

    @Test
    fun recordOpensAFullScreenPageAndCloseReturnsToTheSameTab() {
        tab("Settings").performClick()

        tab("Record").performClick()
        compose.onNode(hasContentDescription("Close")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Instant Mode")).assertIsDisplayed()
        tab("Settings").assertDoesNotExist()

        compose.onNode(hasContentDescription("Close")).performClick()
        compose.onNode(hasContentDescription("Close")).assertDoesNotExist()
        tab("Settings").assertIsSelected()
        tab("Record").assertIsNotSelected()
    }

    @Test
    fun backClosesTheRecordPage() {
        tab("Record").performClick()
        compose.onNode(hasContentDescription("Close")).assertIsDisplayed()

        Espresso.pressBack()

        compose.onNode(hasContentDescription("Close")).assertDoesNotExist()
        tab("Caps").assertIsSelected()
    }

    @Test
    fun backOnAnotherTabReturnsToCaps() {
        tab("Analytics").performClick()

        Espresso.pressBack()

        tab("Caps").assertIsSelected()
        libraryTitle().assertIsDisplayed()
    }
}
