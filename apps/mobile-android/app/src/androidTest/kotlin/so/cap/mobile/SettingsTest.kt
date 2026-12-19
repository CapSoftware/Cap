package so.cap.mobile

import android.content.Intent
import android.net.Uri
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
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
import so.cap.media.VideoEncoderCapabilities
import so.cap.mobile.app.RecordingDefaults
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
        compose.onNode(hasText("Cap Pro")).performScrollTo().assertIsDisplayed()
        row("Open dashboard").assertIsEnabled()
        compose.onNode(hasText("Upgrade to Cap Pro")).assertDoesNotExist()
    }

    @Test
    fun aFreeAccountShowsFreeWhileWebUpgradeIsDisabled() {
        launch(session = empty)
        compose.onNode(hasContentDescription("Account and settings")).performClick()

        compose.onNode(hasText("Plan")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Free")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("New folder")).performScrollTo()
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
        compose.onNode(hasText("Unavailable")).assertIsDisplayed()
        compose.onNode(hasText("Free")).assertDoesNotExist()
        relay.planStatus = null
        relay.planBody = plan(upgraded = false)
        retry.performClick()

        compose.waitUntil(10_000) { session?.plan?.upgraded == false }
        compose.onNode(hasText("Free")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Retry") and hasClickAction()).assertDoesNotExist()
    }

    @Test
    fun aFreeAccountRefreshesThePlanWhenSettingsResumes() {
        launch(session = empty)
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        compose.onNode(hasText("Plan")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Free")).performScrollTo().assertIsDisplayed()

        relay.planBody = plan(upgraded = true)
        scenario.moveToState(Lifecycle.State.CREATED)
        scenario.moveToState(Lifecycle.State.RESUMED)

        compose.waitUntil(10_000) { session?.plan?.upgraded == true }
        compose.onNode(hasText("Cap Pro")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Upgrade to Cap Pro")).assertDoesNotExist()
    }

    @Test
    fun notificationSwitchesSaveAndStayAfterARelaunch() {
        launch()
        openNotifications()
        row("Android notification settings").performScrollTo().assertIsEnabled()
        switch("Views").assertIsOn()
        switch("Reactions").assertIsOn()

        switch("Views").scrollToAndClick()
        switch("Reactions").scrollToAndClick()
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

        switch("Views").scrollToAndClick()
        switch("Reactions").scrollToAndClick()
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
        val request = row("Continue")
        val field = compose.onNode(hasContentDescription("Type DELETE to continue"))
        request.assertIsNotEnabled()

        field.performTextInput("delete")
        request.assertIsNotEnabled()
        field.performTextReplacement("DELETE ")
        request.assertIsNotEnabled()
        field.performTextReplacement("DELETE")
        request.assertIsEnabled()

        request.performScrollTo().performClick()
        compose.onNode(hasText("Delete your Cap account?")).assertIsDisplayed()
        compose
            .onNode(
                hasText(
                    "Request permanent deletion for richie@cap.so? You'll be signed out on this device. This can't be undone."
                )
            )
            .assertIsDisplayed()
        row("Request deletion").assertIsEnabled()
        row("Keep account").performClick()
        compose.onNode(hasText("Delete your Cap account?")).assertDoesNotExist()
        field.assertIsNotFocused()
        request.scrollToAndClick()
        compose.onNode(hasText("Cancel")).performClick()
        compose.onNode(hasText("Delete your Cap account?")).assertDoesNotExist()
        field.assertIsNotFocused()
        assertFalse(relay.requests.any { "account-deletion" in it })
    }

    @Test
    fun profileUsesTheSignedInAccountAndOffersNoRemovalWithoutAPhoto() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        row("richie@cap.so").scrollToAndClick()
        compose
            .onNode(hasContentDescription("First name") and hasText("Richie"))
            .assertIsDisplayed()
        compose
            .onNode(hasContentDescription("Last name (optional)") and hasText("McIlroy"))
            .assertIsDisplayed()
        row("Save changes").assertIsNotEnabled()
        row("Change photo").scrollToAndClick()
        compose.onNode(hasText("Profile picture")).assertIsDisplayed()
        row("Choose a photo").assertIsEnabled()
        compose.onNode(hasText("Remove photo")).assertDoesNotExist()
        row("Cancel").performClick()
        compose.onNode(hasContentDescription("First name")).performTextReplacement("Edited")
        row("Save changes").performScrollTo().assertIsEnabled()
        compose.onNode(hasContentDescription("Back")).performClick()
        row("richie@cap.so").performScrollTo().assertIsDisplayed()
        assertFalse(relay.requests.any { it.startsWith("PATCH /api/mobile/user/profile") })
    }

    @Test
    fun usageSharingRequiresAChoiceAndPersistsOnThisDevice() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        val consent = switch("Share usage analytics")
        consent.performScrollTo().assertIsOff()
        consent.performClick()
        await { runBlocking { app.services.settings.shareUsageAnalytics.first() } }
        relaunch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        switch("Share usage analytics").performScrollTo().assertIsOn().performClick()
        await { runBlocking { !app.services.settings.shareUsageAnalytics.first() } }
        switch("Share usage analytics").assertIsOff()
    }

    @Test
    fun theCaptionsWiFiOnlySwitchControlsMobileDataDownloads() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()

        row("Captions").scrollToAndClick()
        val data = hasText("Use mobile data") and isToggleable()
        compose.waitUntil(10_000) { compose.onAllNodes(data).fetchSemanticsNodes().isNotEmpty() }
        val mobileData = compose.onNode(data)
        mobileData.performScrollTo().assertIsOff()
        assertFalse(runBlocking { app.services.speechModels.preferences.mobileData.first() })
        mobileData.performClick()
        await { runBlocking { app.services.speechModels.preferences.mobileData.first() } }
        mobileData.assertIsOn().performClick()
        await { runBlocking { !app.services.speechModels.preferences.mobileData.first() } }
        mobileData.assertIsOff()
    }

    @Test
    fun recordingDefaultsCanBeChangedAndStayAfterARelaunch() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        row("Recording defaults").scrollToAndClick()
        val quality =
            RecordingDefaults.QUALITIES.last { quality ->
                quality != RecordingDefaults().quality &&
                    (VideoEncoderCapabilities.bestFrameRate(quality, quality * 16 / 9, 60) ?: 0) >=
                        30
            }
        val choice = hasText("${quality}p") and isSelectable()
        compose.waitUntil(10_000) {
            compose.onAllNodes(choice and isEnabled()).fetchSemanticsNodes().isNotEmpty()
        }
        if (quality != 1440)
            compose.onNode(hasText("1440p") and isSelectable()).assertIsNotEnabled()
        compose.onNode(choice).scrollToAndClick()
        compose.onNode(hasText("30") and isSelectable()).scrollToAndClick()
        compose.onNode(hasText("10 s") and isSelectable()).scrollToAndClick()
        switch("Camera").scrollToAndClick()
        switch("Microphone").scrollToAndClick()
        await {
            kotlinx.coroutines.runBlocking {
                val defaults = app.services.settings.recordingDefaults()
                defaults.quality == quality &&
                    defaults.framesPerSecond == 30 &&
                    defaults.countdownSeconds == 10 &&
                    !defaults.cameraOn &&
                    !defaults.microphoneOn
            }
        }

        relaunch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        row("Recording defaults").scrollToAndClick()
        compose.waitUntil(10_000) {
            compose.onAllNodes(choice and isEnabled()).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(choice).performScrollTo().assertIsDisplayed().assertIsSelected()
        compose
            .onNode(hasText("30") and isSelectable())
            .performScrollTo()
            .assertIsDisplayed()
            .assertIsSelected()
        compose
            .onNode(hasText("10 s") and isSelectable())
            .performScrollTo()
            .assertIsDisplayed()
            .assertIsSelected()
        switch("Camera").assertIsOff()
        switch("Microphone").assertIsOff()
    }

    @Test
    fun theCameraDefaultIsScopedToScreenAndStudioRecordings() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        row("Recording defaults").scrollToAndClick()

        compose
            .onNode(hasText("Camera") and hasText("Screen and Studio") and isToggleable())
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
        row("Stay in Cap").performClick()
        compose.onNode(hasText("Acme Studio") and isSelectable()).assertIsNotSelected()
        assertEquals("org_cap", session?.organizationId)
        compose.onNode(hasText("Acme Studio") and isSelectable()).performClick()
        row("Switch to Acme Studio").performClick()
        await { session?.organizationId == "org_acme" }
        compose.onNode(hasText("Acme Studio") and isSelectable()).assertIsSelected()
        row("View Acme Studio settings").performScrollTo().assertIsDisplayed()
        compose
            .onNode(hasText("Create or join an organisation at cap.so."))
            .performScrollTo()
            .assertIsDisplayed()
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

        row("New folder").scrollToAndClick()

        compose.onNode(hasText("New folder") and isHeading()).assertIsDisplayed()
    }

    @Test
    fun theDesignOmittedFeaturesStayReachableAtTheEnd() {
        launch()
        compose.onNode(hasContentDescription("Account and settings")).performClick()

        listOf(
                "Plan",
                "New folder",
                "Import from Loom",
                "Analytics",
                "Open dashboard",
                "App permissions",
                "Help",
                "Privacy policy",
                "Terms of service",
                "Delete account",
            )
            .forEach { label ->
                compose.onNode(hasText(label)).performScrollTo().assertIsDisplayed()
            }
    }
}
