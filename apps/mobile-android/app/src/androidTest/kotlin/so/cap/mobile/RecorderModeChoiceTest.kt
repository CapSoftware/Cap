package so.cap.mobile

import android.Manifest
import android.content.Intent
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.features.permissions.RuntimeAppPermission

@RunWith(AndroidJUnit4::class)
class RecorderModeChoiceTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<DebugCapApplication>()
    private lateinit var scenario: ActivityScenario<MainActivity>

    @After
    fun closeTheApp() {
        if (::scenario.isInitialized) scenario.close()
        app.deniedRuntimePermissions = emptySet()
        app.services.vault.clear()
    }

    @Test
    fun choosingScreenInThePickerIsKeptForWidgetStarts() {
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        launch()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText("Screen")).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(hasText("Screen")).performClick()

        compose.waitUntil(UI_TIMEOUT) { savedInstantMode() == "SCREEN" }
    }

    @Test
    fun usingTheScreenInsteadOfABlockedCameraIsKeptForWidgetStarts() {
        app.deniedRuntimePermissions = setOf(RuntimeAppPermission.Camera)
        launch()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText("Not now")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Not now")).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText("Use screen")).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(hasText("Use screen")).performScrollTo().performClick()

        compose.waitUntil(UI_TIMEOUT) { savedInstantMode() == "SCREEN" }
    }

    @Test
    fun studioOffersNoCameraOrScreenChoice() {
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        launch()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText("Screen")).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(hasContentDescription("Studio Mode")).performClick()

        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText("Screen")).fetchSemanticsNodes().isEmpty()
        }
    }

    private fun savedInstantMode() = runBlocking { app.services.capture.instantMode() }

    private fun launch() {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(
                        LaunchArguments.API_BASE_URL,
                        InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                            ?: "http://localhost:4310",
                    )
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
    }

    private companion object {
        const val UI_TIMEOUT = 15_000L
    }
}
