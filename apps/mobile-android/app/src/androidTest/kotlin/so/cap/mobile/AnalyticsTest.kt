package so.cap.mobile

import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.CapApi
import so.cap.kit.CapEnvironment
import so.cap.kit.CredentialSnapshot
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.analytics.AnalyticsModel
import so.cap.mobile.features.analytics.AnalyticsScreen

@RunWith(AndroidJUnit4::class)
class AnalyticsTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private val richie = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"

    @After
    fun closeTheFixture() {
        relay.close()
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
        lateinit var analytics: AnalyticsModel
        compose.setContent {
            val scope = rememberCoroutineScope()
            val session = remember {
                val environment =
                    checkNotNull(CapEnvironment.parse(relay.origin, allowInsecureLocalhost = true))
                val credentials =
                    CredentialSnapshot(richie.substringBefore(':'), richie.substringAfter(':'))
                val api = CapApi(environment, "Cap-Android/test", credentials = { credentials })
                SessionModel(api, app.services.cache, credentials, scope)
            }
            analytics = session.analytics
            CapTheme {
                AnalyticsScreen(
                    model = analytics,
                    session = session,
                    onBack = null,
                    onOpenCap = {},
                )
            }
        }
        compose.runOnIdle { analytics.organizationChanged("org_cap") }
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
