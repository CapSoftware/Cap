package so.cap.mobile

import android.Manifest
import android.content.Intent
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class RecorderTest {
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture =
        InstrumentationRegistry.getArguments().getString("capFixtureUrl") ?: "http://localhost:4310"
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openTheRecorder() {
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
        compose.onNode(hasText("Record") and isSelectable()).performClick()
    }

    @After
    fun signOut() {
        scenario.close()
        app.services.vault.clear()
    }

    @Test
    fun theRecorderOffersInstantModeAndTheCamera() {
        compose.onNode(hasContentDescription("Instant Mode")).assertIsSelected()
        compose.onNode(hasText("Camera")).assertIsDisplayed()
        compose
            .onNode(hasText("Screen"))
            .assert(
                SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Coming soon")
            )
        compose.onNode(hasContentDescription("Switch to back camera")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Start recording")).assertIsDisplayed()
    }

    @Test
    fun theOtherCaptureModesSayTheyAreComingSoon() {
        compose
            .onNode(hasContentDescription("Studio Mode"))
            .assert(
                SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Coming soon")
            )
            .performClick()

        compose.onNode(hasText("Studio Mode is coming soon")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Studio Mode")).assertDoesNotExist()
    }

    @Test
    fun closingTheRecorderReturnsToCaps() {
        compose.onNode(hasContentDescription("Close")).performClick()

        compose.onNode(hasContentDescription("Close")).assertDoesNotExist()
        compose.onNode(hasText("Caps") and isSelectable()).assertIsSelected()
    }
}
