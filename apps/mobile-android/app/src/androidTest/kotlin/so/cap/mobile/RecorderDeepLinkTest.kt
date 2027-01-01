package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.os.Build
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.core.net.toUri
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.app.RecorderSurfaceCenter

@RunWith(AndroidJUnit4::class)
class RecorderDeepLinkTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture =
        InstrumentationRegistry.getArguments().getString("capFixtureUrl") ?: "http://localhost:4310"
    private lateinit var scenario: ActivityScenario<MainActivity>

    @After
    fun close() {
        if (::scenario.isInitialized) scenario.close()
        app.services.vault.clear()
    }

    @Test
    fun startingInstantFromARecorderLinkUsesTheRecorderCountdown() {
        app.preselectCameraSource()
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            automation.grantRuntimePermission(
                app.packageName,
                Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        val fixtureLaunch =
            Intent(app, MainActivity::class.java)
                .putExtra(LaunchArguments.API_BASE_URL, fixture)
                .putExtra(
                    LaunchArguments.DEBUG_SESSION,
                    "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                )
        ActivityScenario.launch<MainActivity>(fixtureLaunch).close()
        scenario =
            ActivityScenario.launch(
                Intent(
                        Intent.ACTION_VIEW,
                        DeepLink.recorderUrl(RecorderLaunchMode.INSTANT, start = true).toUri(),
                        app,
                        MainActivity::class.java,
                    )
                    .putExtra(
                        RecorderSurfaceCenter.EXTRA_START_TOKEN,
                        app.services.recorderSurfaces.prepareStart(RecorderLaunchMode.INSTANT),
                    )
                    .putExtra(LaunchArguments.API_BASE_URL, fixture)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )

        compose.waitUntil(5_000) {
            compose
                .onAllNodes(hasContentDescription("Cancel"))
                .fetchSemanticsNodes()
                .isNotEmpty() ||
                compose
                    .onAllNodes(hasContentDescription("Stop recording"))
                    .fetchSemanticsNodes()
                    .isNotEmpty()
        }
        val cancelling =
            compose.onAllNodes(hasContentDescription("Cancel")).fetchSemanticsNodes().isNotEmpty()
        val stopping =
            compose
                .onAllNodes(hasContentDescription("Stop recording"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        assertTrue(cancelling || stopping)
        assertEquals(cancelling, app.services.recordingUploads.jobs.isEmpty())
    }
}
