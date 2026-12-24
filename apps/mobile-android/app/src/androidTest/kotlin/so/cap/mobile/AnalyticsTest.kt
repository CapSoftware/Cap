package so.cap.mobile

import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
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
import so.cap.kit.AnalyticsRange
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

    @Before fun startWithNothingSaved() = runBlocking { app.services.cache.removeAll() }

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

    private fun request(range: String) = "GET /api/mobile/analytics?range=$range"

    @Test
    fun everyRangeIsAskedForOnceAndTheNextOnesAreReadyBeforeYouChooseThem() {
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
        await { analytics.loaded(AnalyticsRange.MONTH) != null }
        await { analytics.loaded(AnalyticsRange.DAY) != null }
        // The week and the month it's compared with are asked for side by side.
        assertEquals(setOf("7d", "30d").map(::request).toSet(), analyticsRequests.take(2).toSet())
        assertEquals(setOf("7d", "30d", "24h").map(::request).toSet(), analyticsRequests.toSet())
        compose.onNode(tab("7 days")).assertIsSelected()

        for (label in listOf("24 hours", "30 days", "All time", "7 days")) {
            compose.onNode(tab(label)).performScrollTo().performClick()
            await { analytics.loaded(analytics.range) != null }
            compose.onNode(tab(label)).assertIsSelected()
        }

        assertEquals(
            listOf("24h", "30d", "7d", "lifetime").map(::request),
            analyticsRequests.sorted(),
        )
    }

    private fun tab(label: String) = hasText(label) and hasClickAction()
}
