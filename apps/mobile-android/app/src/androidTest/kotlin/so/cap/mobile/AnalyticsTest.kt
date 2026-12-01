package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class AnalyticsTest {
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private val richie = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"

    private var scenario: ActivityScenario<MainActivity>? = null

    @Before
    fun forgetEverything() {
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    @After
    fun closeTheApp() {
        scenario?.close()
        relay.close()
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    private val analyticsRequests
        get() = relay.requests.filter { it.startsWith("GET /api/mobile/analytics") }

    private fun await(signal: () -> Boolean) {
        val resource =
            object : IdlingResource {
                override val isIdleNow: Boolean
                    get() = signal()
            }
        compose.registerIdlingResource(resource)
        try {
            compose.waitForIdle()
        } finally {
            compose.unregisterIdlingResource(resource)
        }
    }

    private fun awaitRequest(range: String) {
        await { "GET /api/mobile/analytics?range=$range" in analyticsRequests }
    }

    @Test
    fun switchingRangeAsksForEachRange() {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(LaunchArguments.DEBUG_SESSION, richie)
            )
        compose.onNode(hasText("Analytics") and hasClickAction()).performClick()
        awaitRequest("7d")
        compose.onNode(hasContentDescription("Last 7 days")).assertIsSelected()

        for ((label, range) in
            listOf("Last 24 hours" to "24h", "Last 30 days" to "30d", "All time" to "lifetime")) {
            compose.onNode(hasContentDescription(label) and hasClickAction()).performClick()
            awaitRequest(range)
            compose.onNode(hasContentDescription(label)).assertIsSelected()
        }

        assertEquals(
            listOf("7d", "24h", "30d", "lifetime").map { "GET /api/mobile/analytics?range=$it" },
            analyticsRequests,
        )
    }
}
