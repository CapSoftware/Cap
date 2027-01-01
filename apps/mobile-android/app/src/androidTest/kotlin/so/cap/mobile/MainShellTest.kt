package so.cap.mobile

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class MainShellTest {
    @get:Rule val compose = createAndroidComposeRule<MainActivity>()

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
