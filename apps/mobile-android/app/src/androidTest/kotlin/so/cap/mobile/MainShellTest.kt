package so.cap.mobile

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.After
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.CredentialSnapshot

@RunWith(AndroidJUnit4::class)
class MainShellTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val vault = ApplicationProvider.getApplicationContext<CapApplication>().services.vault
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun startSignedIn() {
        vault.replace(CredentialSnapshot("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie"))
        scenario = ActivityScenario.launch(MainActivity::class.java)
    }

    @After
    fun signOut() {
        scenario.close()
        vault.clear()
    }

    private fun tab(title: String) = compose.onNode(hasText(title) and isSelectable())

    private fun pageTitle(title: String) = compose.onNode(hasText(title) and !isSelectable())

    @Test
    fun theAppStartsOnCaps() {
        tab("Caps").assertIsSelected()
        pageTitle("Caps").assertIsDisplayed()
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
        pageTitle("Caps").assertIsDisplayed()
    }

    @Test
    fun recordOpensAFullScreenPageAndCloseReturnsToTheSameTab() {
        tab("Settings").performClick()

        tab("Record").performClick()
        compose.onNode(hasContentDescription("Close")).assertIsDisplayed()
        pageTitle("Record").assertIsDisplayed()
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
        pageTitle("Caps").assertIsDisplayed()
    }
}
