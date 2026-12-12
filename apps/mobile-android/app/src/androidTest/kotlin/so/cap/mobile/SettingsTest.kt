package so.cap.mobile

import android.content.Intent
import android.net.Uri
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.app.SessionModel

@RunWith(AndroidJUnit4::class)
class SettingsTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture =
        InstrumentationRegistry.getArguments().getString("capFixtureUrl") ?: "http://localhost:4310"
    private val relay = FixtureRelay(fixture)
    private val richieKey = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e"
    private val richie = "$richieKey:user_richie"
    private val empty = "1f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_empty"

    private lateinit var scenario: ActivityScenario<MainActivity>
    private lateinit var sessions: SessionHolder
    private lateinit var keyboard: KeyboardSettled

    private val session: SessionModel?
        get() = sessions.session

    private val loaded =
        object : IdlingResource {
            override val isIdleNow: Boolean
                get() {
                    val session = session ?: return false
                    if (session.bootstrap == null && session.bootstrapError == null) return false
                    return session.plan != null || session.planError != null
                }
        }

    @Before
    fun forgetEverything() {
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    @After
    fun closeTheApp() {
        compose.unregisterIdlingResource(loaded)
        compose.unregisterIdlingResource(keyboard)
        scenario.close()
        relay.close()
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    private fun serverNotifications(): JSONObject {
        val request =
            Request.Builder()
                .url("$fixture/api/mobile/user/notification-preferences")
                .header("Authorization", "Bearer $richieKey")
                .build()
        return OkHttpClient().newCall(request).execute().use { JSONObject(it.body.string()) }
    }

    private fun launch(session: String = richie, link: String? = null) {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .apply {
                        if (link != null) setAction(Intent.ACTION_VIEW).setData(Uri.parse(link))
                    }
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(LaunchArguments.DEBUG_SESSION, session)
            )
        compose.waitForIdle()
        scenario.onActivity {
            sessions = ViewModelProvider(it)[SessionHolder::class.java]
            keyboard = KeyboardSettled(it)
        }
        compose.registerIdlingResource(loaded)
        compose.registerIdlingResource(keyboard)
        compose.waitForIdle()
    }

    private fun relaunch() {
        compose.unregisterIdlingResource(loaded)
        compose.unregisterIdlingResource(keyboard)
        scenario.close()
        launch()
    }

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

    private fun plan(upgraded: Boolean) =
        """{"upgraded":$upgraded,"stripeSubscriptionStatus":null}"""

    private fun row(title: String) = compose.onNode(hasText(title) and hasClickAction())

    private fun switch(title: String) = compose.onNode(hasText(title) and isToggleable())

    private fun SemanticsNodeInteraction.scrollToAndClick() =
        performScrollTo().assertIsDisplayed().performClick()

    private fun openNotifications() {
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        row("Notifications").scrollToAndClick()
        await {
            val model = session?.notificationSettings ?: return@await false
            model.preferences != null || model.loadError != null
        }
    }

    private fun awaitSaves(count: Int) {
        await {
            val saving = session?.notificationSettings?.isSaving ?: return@await false
            !saving &&
                relay.requests.count { it == "PATCH /api/mobile/user/notification-preferences" } >=
                    count
        }
    }

    @Test
    fun aProAccountShowsCapPro() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()

        compose.onNode(hasText("Plan")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Cap Pro")).assertIsDisplayed()
        compose.onNode(hasText("Upgrade to Cap Pro")).assertDoesNotExist()
    }

    @Test
    fun aFreeAccountShowsFreeWhileWebUpgradeIsDisabled() {
        launch(session = empty)
        compose.onNode(hasContentDescription("Account and settings")).performClick()

        compose.onNode(hasText("Plan")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Free")).assertIsDisplayed()
        compose.onNode(hasText("Folders")).performScrollTo()
        compose.onNode(hasText("Upgrade to Cap Pro")).assertDoesNotExist()
    }

    @Test
    fun aFailedPlanReadCanBeRetried() {
        relay.planStatus = 500
        launch(session = empty)
        compose.onNode(hasContentDescription("Account and settings")).performClick()

        compose.onNode(hasText("Plan")).performScrollTo().assertIsDisplayed()
        val retry = compose.onNode(hasText("Retry") and hasClickAction())
        retry.performScrollTo().assertIsDisplayed()
        relay.planStatus = null
        relay.planBody = plan(upgraded = false)
        retry.performClick()

        compose.waitUntil(10_000) { session?.plan?.upgraded == false }
        compose.onNode(hasText("Free")).assertIsDisplayed()
        compose.onNode(hasText("Retry") and hasClickAction()).assertDoesNotExist()
    }

    @Test
    fun aFreeAccountRefreshesThePlanWhenSettingsResumes() {
        launch(session = empty)
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        compose.onNode(hasText("Plan")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Free")).assertIsDisplayed()

        relay.planBody = plan(upgraded = true)
        scenario.moveToState(Lifecycle.State.CREATED)
        scenario.moveToState(Lifecycle.State.RESUMED)

        compose.waitUntil(10_000) { session?.plan?.upgraded == true }
        compose.onNode(hasText("Cap Pro")).assertIsDisplayed()
        compose.onNode(hasText("Upgrade to Cap Pro")).assertDoesNotExist()
    }

    @Test
    fun notificationSwitchesSaveAndStayAfterARelaunch() {
        launch()
        openNotifications()
        switch("Views").assertIsOn()
        switch("Reactions").assertIsOn()

        switch("Views").performClick()
        switch("Reactions").performClick()
        awaitSaves(2)

        switch("Views").assertIsOff()
        switch("Reactions").assertIsOff()
        val saved = serverNotifications()
        assertFalse(saved.getBoolean("views"))
        assertFalse(saved.getBoolean("reactions"))

        relaunch()
        openNotifications()
        switch("Views").assertIsOff()
        switch("Reactions").assertIsOff()

        switch("Views").performClick()
        switch("Reactions").performClick()
        awaitSaves(4)

        switch("Views").assertIsOn()
        switch("Reactions").assertIsOn()
        val restored = serverNotifications()
        assertEquals(true, restored.getBoolean("views"))
        assertEquals(true, restored.getBoolean("reactions"))
    }

    @Test
    fun onlyTypingDeleteEnablesTheRequest() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        row("Delete account").scrollToAndClick()
        val request = compose.onNode(hasText("Request account deletion") and hasClickAction())
        val field = compose.onNode(hasContentDescription("Type DELETE to confirm"))
        request.assertIsNotEnabled()

        field.performTextInput("delete")
        request.assertIsNotEnabled()
        field.performTextReplacement("DELETE")
        request.assertIsEnabled()

        request.performScrollTo().performClick()
        compose.onNode(hasText("Delete your Cap account?")).assertIsDisplayed()
        compose.onNode(hasText("You'll be signed out on this device.")).assertIsDisplayed()
        compose.onNode(hasText("Cancel")).performClick()
        compose.onNode(hasText("Delete your Cap account?")).assertDoesNotExist()
        field.assertIsNotFocused()
        assertFalse(relay.requests.any { "account-deletion" in it })
    }

    @Test
    fun theCaptionsWiFiOnlySwitchControlsMobileDataDownloads() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()

        val wifiOnly = compose.onNode(hasContentDescription("Download on Wi-Fi only"))
        wifiOnly.performScrollTo().assertIsOn()
        wifiOnly.performClick()

        await {
            runBlocking { app.services.speechModels.preferences.mobileData.first() }
        }
        compose.onNode(hasContentDescription("Download on Wi-Fi only")).assertIsOff()
    }

    @Test
    fun recordingDefaultsCanBeChangedAndStayAfterARelaunch() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        row("Quality").scrollToAndClick()

        compose.onNode(hasText("1440") and isSelectable()).performClick()
        compose.onNode(hasText("30") and isSelectable()).performClick()
        compose.onNode(hasText("10") and isSelectable()).performClick()
        compose
            .onNode(hasContentDescription("Start screen and studio recordings with the camera on"))
            .performScrollTo()
            .performClick()
        compose.onNode(hasContentDescription("Start with the microphone on")).performClick()
        await {
            kotlinx.coroutines.runBlocking {
                val defaults = app.services.settings.recordingDefaults()
                defaults.quality == 1440 &&
                    defaults.framesPerSecond == 30 &&
                    defaults.countdownSeconds == 10 &&
                    !defaults.cameraOn &&
                    !defaults.microphoneOn
            }
        }

        relaunch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        compose.onNode(hasText("1440p")).assertIsDisplayed()
        compose.onNode(hasText("30")).assertIsDisplayed()
        compose.onNode(hasText("10 s")).assertIsDisplayed()

        row("Quality").scrollToAndClick()
        compose.onNode(hasText("1440") and isSelectable()).assertIsSelected()
        compose.onNode(hasText("30") and isSelectable()).assertIsSelected()
        compose.onNode(hasText("10") and isSelectable()).assertIsSelected()
        compose
            .onNode(hasContentDescription("Start screen and studio recordings with the camera on"))
            .assertIsOff()
        compose.onNode(hasContentDescription("Start with the microphone on")).assertIsOff()
    }

    @Test
    fun theCameraDefaultIsScopedToScreenAndStudioRecordings() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        compose.onNode(hasText("Camera on")).performScrollTo().assertIsDisplayed()
        row("Quality").scrollToAndClick()

        compose
            .onNode(hasContentDescription("Start screen and studio recordings with the camera on"))
            .performScrollTo()
            .assertIsDisplayed()
    }

    @Test
    fun organisationsUseRadioRowsAndSwitchTheActiveWorkspace() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        row("Organisation").scrollToAndClick()

        compose.onNode(hasText("Cap") and isSelectable()).assertIsSelected()
        compose.onNode(hasText("Acme Studio") and isSelectable()).performClick()
        await { session?.organizationId == "org_acme" }
        compose.onNode(hasText("Acme Studio") and isSelectable()).assertIsSelected()
        compose.onNode(hasText("Create or join an organisation at cap.so.")).assertIsDisplayed()
    }

    @Test
    fun organisationAnalyticsOpensFromSettings() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()

        row("Analytics").scrollToAndClick()

        compose.onNode(hasContentDescription("Last 7 days")).assertIsSelected()
    }

    @Test
    fun backFromATopCapReturnsToOrganisationAnalytics() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        row("Analytics").scrollToAndClick()
        val first = hasContentDescription("1. ", substring = true) and hasClickAction()
        compose.waitUntil(10_000) { compose.onAllNodes(first).fetchSemanticsNodes().isNotEmpty() }

        compose.onNode(first).performScrollTo().performClick()
        compose.waitUntil(10_000) {
            compose
                .onAllNodes(hasContentDescription("Playback speed 1×"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        Espresso.pressBack()

        compose.onNode(hasContentDescription("Last 7 days")).assertIsSelected()
    }

    @Test
    fun theFoldersShortcutStartsANewFolderAfterACapWasOpen() {
        launch(link = "cap://s/cap_london")
        compose.waitUntil(10_000) {
            compose
                .onAllNodes(hasContentDescription("Playback speed 1×"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.onNode(hasContentDescription("Account and settings")).performClick()

        row("Folders").scrollToAndClick()

        compose.onNode(hasText("New folder") and isHeading()).assertIsDisplayed()
    }

    @Test
    fun theDesignOmittedFeaturesStayReachableAtTheEnd() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()

        listOf(
                "Plan",
                "Folders",
                "Import from Loom",
                "Analytics",
                "View the Cap dashboard",
                "Help & Support",
                "Privacy Policy",
                "Terms of Service",
                "Delete account",
            )
            .forEach { label ->
                compose.onNode(hasText(label)).performScrollTo().assertIsDisplayed()
            }
    }
}
