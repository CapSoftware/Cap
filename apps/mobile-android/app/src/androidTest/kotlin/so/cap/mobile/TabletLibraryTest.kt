package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.isRoot
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.Job
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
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
        assertTrue(isBesideACap())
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
        assertTrue(isBesideACap())
    }

    @Test
    fun aFoldersBackArrowLeavesTheFolderAndKeepsTheCap() {
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).performClick()
        heading("Launch").assertIsDisplayed()

        compose.onNode(hasContentDescription("Back")).performClick()

        heading("Launch").assertDoesNotExist()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertIsDisplayed()
        assertTrue(isBesideACap())
    }

    @Test
    fun deletingTheSelectedSearchResultClearsOnlyTheDetail() {
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).performClick()
        compose.onNode(hasText("Search this folder")).performClick()
        val field =
            compose.onNode(hasContentDescription("Search this folder") and hasSetTextAction())
        field.performTextInput("Walkthrough")
        field.performImeAction()
        val result =
            hasAnyAncestor(hasTestTag("library")) and
                hasText("Walkthrough: the new Cap 0.6.2 editor") and
                hasClickAction()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(result).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(result).performClick().assertIsSelected()

        field.performTextReplacement("not a matching title")
        compose
            .onNode(hasText("Nothing called \u201Cnot a matching title\u201D"))
            .assertIsDisplayed()
        assertTrue(isBesideACap())
        field.performTextReplacement("Walkthrough")
        compose.onNode(result).assertIsSelected().performTouchInput { longClick() }
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasTestTag("peek-video")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Delete")).performClick()

        compose.waitUntil(UI_TIMEOUT) { !isBesideACap() }
        compose.onNode(result).assertDoesNotExist()
        assertFalse(isBesideACap())
        compose.onNode(hasText("Walkthrough") and hasSetTextAction()).assertIsDisplayed()
        compose.onNode(hasContentDescription("Close search")).performClick()
        heading("Launch").assertIsDisplayed()
    }

    @Test
    fun switchingTheLibraryOrganisationClearsTheOpenCap() {
        lateinit var switch: Job
        lateinit var previous: String
        scenario.onActivity {
            val session = checkNotNull(ViewModelProvider(it)[SessionHolder::class.java].session)
            previous = checkNotNull(session.organizationId)
            val other =
                checkNotNull(session.bootstrap).organizations.first { org -> org.id != previous }
            switch = checkNotNull(session.switchOrganization(other))
        }
        try {
            runBlocking { switch.join() }
            assertFalse(isBesideACap())
        } finally {
            var restore: Job? = null
            scenario.onActivity {
                val session = checkNotNull(ViewModelProvider(it)[SessionHolder::class.java].session)
                val original =
                    checkNotNull(session.bootstrap).organizations.first { org ->
                        org.id == previous
                    }
                restore = session.switchOrganization(original)
            }
            runBlocking { restore?.join() }
        }
    }

    @Test
    fun backClearsTheSelectionAndThenReturnsToTheRecorder() {
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        assertFalse(isBesideACap())
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.onNode(hasContentDescription("Open the library")).assertIsDisplayed()
    }

    @Test
    fun closingTheLibraryReturnsToTheRecorder() {
        compose.onNode(hasContentDescription("Close")).performClick()

        compose.onNode(hasContentDescription("Open the library")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertDoesNotExist()
    }

    private fun isBesideACap(): Boolean {
        val library = compose.onNode(hasTestTag("library")).fetchSemanticsNode()
        return library.size.width < compose.onNode(isRoot()).fetchSemanticsNode().size.width * 0.9f
    }

    private fun heading(text: String): SemanticsNodeInteraction =
        compose.onNode(hasText(text) and isHeading())

    private companion object {
        const val UI_TIMEOUT = 15_000L
    }
}
