package so.cap.mobile

import android.content.Intent
import android.os.ParcelFileDescriptor
import android.view.accessibility.AccessibilityEvent
import androidx.browser.customtabs.CustomTabsClient
import androidx.browser.customtabs.CustomTabsService
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.core.net.toUri
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class BrowserSignInTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val automation = instrumentation.uiAutomation
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fakeBrowser = instrumentation.context.packageName
    private var previousBrowser: String? = null
    private var scenario: ActivityScenario<MainActivity>? = null

    private fun shell(command: String): String =
        ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand(command))
            .bufferedReader()
            .use { it.readText() }

    private fun defaultBrowser(): String? =
        Intent(Intent.ACTION_VIEW, "https://cap.so".toUri())
            .resolveActivity(app.packageManager)
            ?.packageName
            ?.takeIf { it != "android" }

    private fun makeDefaultBrowser(browser: String) {
        shell("cmd role add-role-holder --user 0 $BROWSER_ROLE $browser 0")
    }

    @Before
    fun makeTheFakeBrowserTheDefault() {
        app.services.vault.clear()
        previousBrowser = defaultBrowser()
        makeDefaultBrowser(fakeBrowser)
        assertEquals(fakeBrowser, defaultBrowser())
    }

    @After
    fun restoreTheDefaultBrowser() {
        try {
            scenario?.close()
        } finally {
            val previous = previousBrowser
            if (previous == null) {
                shell("cmd role remove-role-holder --user 0 $BROWSER_ROLE $fakeBrowser 0")
            } else {
                makeDefaultBrowser(previous)
            }
            app.services.vault.clear()
        }
    }

    private fun chromeWasOpenedOn(url: String): Boolean =
        shell("dumpsys activity activities").lineSequence().any {
            "cmp=$CHROME/" in it && "dat=$url" in it
        }

    private fun browserOpenedByGoogleSignIn(): CharSequence {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, "https://cap.so")
            )
        val google = compose.onNode(hasText("Continue with Google"))
        google.performScrollTo()
        return automation
            .executeAndWaitForEvent(
                { google.performClick() },
                {
                    it.eventType == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED &&
                        it.packageName in listOf(CHROME, fakeBrowser)
                },
                TIMEOUT_MILLIS,
            )
            .packageName
    }

    @Test
    fun googleSignInOpensChromesAuthTabWhenTheDefaultBrowserHasNone() {
        assumeTrue(CustomTabsClient.isAuthTabSupported(app, CHROME))

        assertEquals(CHROME, browserOpenedByGoogleSignIn())
        assertTrue(chromeWasOpenedOn("https://cap.so/api/mobile/session/request"))
    }

    @Test
    fun googleSignInOpensTheDefaultBrowserWhenNoBrowserHasAuthTab() {
        val customTabsBrowsers =
            app.packageManager.queryIntentServices(
                Intent(CustomTabsService.ACTION_CUSTOM_TABS_CONNECTION),
                0,
            )
        assumeTrue(
            customTabsBrowsers.none {
                CustomTabsClient.isAuthTabSupported(app, it.serviceInfo.packageName)
            }
        )

        assertEquals(fakeBrowser, browserOpenedByGoogleSignIn())
    }

    private companion object {
        const val CHROME = "com.android.chrome"
        const val BROWSER_ROLE = "android.app.role.BROWSER"
        const val TIMEOUT_MILLIS = 20_000L
    }
}
