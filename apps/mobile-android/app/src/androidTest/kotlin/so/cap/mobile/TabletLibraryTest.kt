package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.SessionHolder

@RunWith(AndroidJUnit4::class)
class TabletLibraryTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openTheLibraryWithACap() {
        val window = app.resources.configuration
        assumeTrue(window.screenWidthDp >= 600 && window.screenHeightDp >= 480)
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
        compose.waitUntil(UI_TIMEOUT) {
            compose
                .onAllNodes(hasContentDescription("Open the library"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNode(hasContentDescription("Open the library")).performClick()
        lateinit var library: LibraryModel
        scenario.onActivity {
            val session = checkNotNull(ViewModelProvider(it)[SessionHolder::class.java].session)
            library = session.library(checkNotNull(session.currentLibraryKey))
        }
        compose.waitUntil(UI_TIMEOUT) { library.caps.isNotEmpty() }
        compose.onNode(hasText(library.caps.first().title)).performClick()
        compose.onNode(hasText("Pick a Cap")).assertDoesNotExist()
    }

    @After
    fun closeTheApp() {
        if (::scenario.isInitialized) scenario.close()
        relay.close()
        app.services.vault.clear()
    }

    @Test
    fun aFolderInTheSidebarOpensBesideTheSelectedCap() {
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).performClick()

        heading("Launch").assertIsDisplayed()
        compose.onNode(hasText("Pick a Cap")).assertDoesNotExist()
    }

    @Test
    fun aFoldersBackArrowLeavesTheFolderAndKeepsTheCap() {
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).performClick()
        heading("Launch").assertIsDisplayed()

        compose.onNode(hasContentDescription("Back")).performClick()

        heading("Launch").assertDoesNotExist()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertIsDisplayed()
        compose.onNode(hasText("Pick a Cap")).assertDoesNotExist()
    }

    @Test
    fun closingTheLibraryReturnsToTheRecorder() {
        compose.onNode(hasContentDescription("Close")).performClick()

        compose.onNode(hasContentDescription("Open the library")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertDoesNotExist()
    }

    private fun heading(text: String): SemanticsNodeInteraction =
        compose.onNode(hasText(text) and isHeading())

    private companion object {
        const val UI_TIMEOUT = 15_000L
    }
}
