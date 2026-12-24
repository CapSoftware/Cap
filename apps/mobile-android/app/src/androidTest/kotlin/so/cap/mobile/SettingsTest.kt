package so.cap.mobile

import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.text.format.Formatter
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDisplayed
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.isPopup
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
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
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BubbleSpot
import so.cap.media.VideoEncoderCapabilities
import so.cap.mobile.app.MadeKind
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.madeTitle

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

    private fun openSettings() {
        compose.onNode(hasContentDescription("Account and settings")).performClick()
    }

    private fun choose(title: String, option: String) {
        val item = hasText(option) and hasClickAction() and hasAnyAncestor(isPopup())
        row(title).scrollToAndClick()
        compose.waitUntil(10_000) {
            compose.onAllNodes(item and isEnabled()).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(item).performClick()
        compose.onNode(hasText(title) and hasText(option)).assertExists()
    }

    private fun awaitNameSaves(count: Int) {
        await {
            session?.profile?.isSaving == false &&
                relay.requests.count { it.startsWith("PATCH /api/mobile/user/profile") } >= count
        }
    }

    private fun awaitOrganizationSaves(count: Int) {
        await {
            relay.requests.count { it == "PATCH /api/mobile/organization/settings" } >= count &&
                session?.organizationWrites?.isLocked == false
        }
    }

    private fun openNotifications() {
        openSettings()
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
        openSettings()

        compose.onNode(hasText("Plan") and hasText("Cap Pro")).scrollToAndClick()

        compose.onNode(hasText("Recording length") and hasText("No limit")).assertIsDisplayed()
        row("Open dashboard").performScrollTo().assertIsEnabled()
        compose.onNode(hasText("Upgrade to Cap Pro")).assertDoesNotExist()
    }

    @Test
    fun aFreeAccountSaysItsLimitWhileWebUpgradeIsDisabled() {
        launch(session = empty)
        openSettings()

        compose.onNode(hasText("Plan") and hasText("Free")).scrollToAndClick()

        compose.onNode(hasText("Recording length") and hasText("5 minutes")).assertIsDisplayed()
        compose.onNode(hasText("Upgrade to Cap Pro")).assertDoesNotExist()
    }

    @Test
    fun aFailedPlanReadCanBeRetried() {
        relay.planStatus = 500
        launch(session = empty)
        openSettings()

        compose.onNode(hasText("Plan") and hasText("Couldn't check")).scrollToAndClick()
        compose.onNode(hasText("Recording length")).assertDoesNotExist()
        // Starting, opening Settings and opening Plan each read it once by themselves.
        await { relay.planAnswers.get() >= 3 }
        relay.planStatus = null
        relay.planBody = plan(upgraded = false)
        row("Retry").scrollToAndClick()

        compose.waitUntil(10_000) { session?.plan?.upgraded == false }
        compose.onNode(hasText("Recording length") and hasText("5 minutes")).assertIsDisplayed()
        row("Retry").assertDoesNotExist()
    }

    @Test
    fun aFreeAccountRefreshesThePlanWhenSettingsResumes() {
        launch(session = empty)
        openSettings()
        compose.onNode(hasText("Plan") and hasText("Free")).performScrollTo().assertIsDisplayed()

        relay.planBody = plan(upgraded = true)
        scenario.moveToState(Lifecycle.State.CREATED)
        scenario.moveToState(Lifecycle.State.RESUMED)

        compose.waitUntil(10_000) { session?.plan?.upgraded == true }
        compose.onNode(hasText("Plan") and hasText("Cap Pro")).performScrollTo().assertIsDisplayed()
    }

    @Test
    fun notificationSwitchesSaveAndStayAfterARelaunch() {
        launch()
        openNotifications()
        row(app.getString(R.string.notification_channel_uploads))
            .performScrollTo()
            .assertIsEnabled()
        switch("Views by people signed in").assertIsOn()
        switch("Reactions").assertIsOn()

        switch("Views by people signed in").scrollToAndClick()
        switch("Reactions").scrollToAndClick()
        awaitSaves(2)

        switch("Views by people signed in").assertIsOff()
        switch("Reactions").assertIsOff()
        val saved = serverNotifications()
        assertFalse(saved.getBoolean("views"))
        assertFalse(saved.getBoolean("reactions"))

        relaunch()
        openNotifications()
        switch("Views by people signed in").assertIsOff()
        switch("Reactions").assertIsOff()

        switch("Views by people signed in").scrollToAndClick()
        switch("Reactions").scrollToAndClick()
        awaitSaves(4)

        switch("Views by people signed in").assertIsOn()
        switch("Reactions").assertIsOn()
        val restored = serverNotifications()
        assertEquals(true, restored.getBoolean("views"))
        assertEquals(true, restored.getBoolean("reactions"))
    }

    @Test
    fun onlyTypingDeleteEnablesTheRequest() {
        launch()
        openSettings()
        row("richie@cap.so").scrollToAndClick()
        row("Delete account").scrollToAndClick()
        val request = row("Continue")
        val field = compose.onNode(hasContentDescription("Type DELETE to continue"))
        request.performScrollTo().assertIsNotEnabled()

        field.performTextInput("delete")
        request.assertIsNotEnabled()
        field.performTextReplacement("DELETE ")
        request.assertIsNotEnabled()
        field.performTextReplacement("DELETE")
        request.assertIsEnabled()

        request.scrollToAndClick()
        compose.onNode(hasText("Delete your Cap account?")).assertIsDisplayed()
        compose
            .onNode(
                hasText(
                    "Cap will permanently delete richie@cap.so, and you'll be signed out on this phone."
                )
            )
            .assertIsDisplayed()
        row("Request deletion").assertIsEnabled()
        row("Cancel").performClick()
        compose.onNode(hasText("Delete your Cap account?")).assertDoesNotExist()
        field.assertIsNotFocused()
        request.scrollToAndClick()
        Espresso.pressBack()
        compose.onNode(hasText("Delete your Cap account?")).assertDoesNotExist()
        assertFalse(relay.requests.any { "account-deletion" in it })
    }

    @Test
    fun aNameIsEditedInPlaceUndoneInOneTapAndAnEmptyOneChangesNothing() {
        relay.savesNames = true
        launch()
        openSettings()
        row("richie@cap.so").scrollToAndClick()
        compose
            .onNode(hasContentDescription("Last name") and hasText("McIlroy"))
            .assertIsDisplayed()
        val first = compose.onNode(hasContentDescription("First name"))

        first.performClick()
        first.assertIsFocused()
        first.performTextReplacement("")
        first.performImeAction()
        compose.onNode(hasContentDescription("First name") and hasText("Richie")).assertExists()
        assertFalse(relay.requests.any { it.startsWith("PATCH /api/mobile/user/profile") })

        first.performTextReplacement("Edited")
        first.performImeAction()
        awaitNameSaves(1)
        assertEquals("Edited", session?.bootstrap?.user?.name)
        compose.onNode(hasText("Name changed")).assertExists()

        row("Undo").performClick()
        awaitNameSaves(2)
        assertEquals("Richie", session?.bootstrap?.user?.name)
        assertNull(session?.toasts?.current?.value)
        compose.onNode(hasContentDescription("First name") and hasText("Richie")).assertExists()
    }

    @Test
    fun anOrganisationsNameIsUndoneInOneTap() {
        relay.savesOrganizations = true
        launch()
        openSettings()
        compose.onNode(hasText("Organisation") and hasText("Cap")).scrollToAndClick()
        val name = compose.onNode(hasContentDescription("Name"))
        compose.waitUntil(10_000) { name.isDisplayed() }

        name.performTextReplacement("Cap Studio")
        name.performImeAction()
        awaitOrganizationSaves(1)
        compose.onNode(hasText("Organisation updated")).assertExists()

        row("Undo").performClick()
        awaitOrganizationSaves(2)
        compose.onNode(hasContentDescription("Name") and hasText("Cap")).assertExists()
        await { session?.toasts?.current?.value == null }
    }

    @Test
    fun whatWasLoadedCanBeReadButNotChangedUntilCapIsBack() {
        val line = hasText("Offline. Showing what was last loaded.")
        launch()
        openSettings()
        compose.onNode(line).assertDoesNotExist()
        compose.onNode(hasText("Organisation") and hasText("Cap")).scrollToAndClick()
        val organisation = compose.onNode(hasContentDescription("Name"))
        compose.waitUntil(10_000) { organisation.isDisplayed() }
        organisation.assertIsEnabled()

        relay.unreachable = true
        relaunch()
        openSettings()
        compose.onNode(line).assertIsDisplayed()
        compose.onNode(hasText("Plan") and hasText("Cap Pro")).assertExists()
        compose.onNode(hasText("Organisation") and hasText("Cap")).scrollToAndClick()
        compose.waitUntil(10_000) { organisation.isDisplayed() }
        compose.onNode(line).assertIsDisplayed()
        organisation.assertIsNotEnabled()
        row("Change icon").assertIsNotEnabled()
        row("Retry").assertDoesNotExist()
        Espresso.pressBack()
        row("richie@cap.so").scrollToAndClick()
        compose.onNode(hasContentDescription("First name")).assertIsNotEnabled()
        row("Change photo").assertIsNotEnabled()

        relay.unreachable = false
        Espresso.pressBack()
        await { session?.bootstrapError == null && session?.planError == null }
        compose.onNode(line).assertDoesNotExist()
        row("richie@cap.so").scrollToAndClick()
        compose.onNode(hasContentDescription("First name")).assertIsEnabled()
    }

    @Test
    fun aNameTheServerRefusesGoesBackToTheOneItKeeps() {
        launch()
        openSettings()
        row("richie@cap.so").scrollToAndClick()
        val first = compose.onNode(hasContentDescription("First name"))

        first.performTextReplacement("Edited")
        first.performImeAction()
        awaitNameSaves(1)

        assertEquals("Richie", session?.bootstrap?.user?.name)
        compose.onNode(hasContentDescription("First name") and hasText("Richie")).assertExists()
    }

    @Test
    fun theCaptionsWiFiOnlySwitchControlsMobileDataDownloads() {
        launch()
        openSettings()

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
        openSettings()
        row("Recording").scrollToAndClick()
        val quality =
            RecordingDefaults.QUALITIES.last { quality ->
                quality != RecordingDefaults().quality &&
                    (VideoEncoderCapabilities.bestFrameRate(quality, quality * 16 / 9, 60) ?: 0) >=
                        30
            }
        choose("Quality", "${quality}p")
        choose("Frame rate", "30 fps")
        choose("Countdown", "10 seconds")
        switch("Camera").scrollToAndClick()
        switch("Microphone").scrollToAndClick()
        await {
            runBlocking {
                val defaults = app.services.settings.recordingDefaults()
                defaults.quality == quality &&
                    defaults.framesPerSecond == 30 &&
                    defaults.countdownSeconds == 10 &&
                    !defaults.cameraOn &&
                    !defaults.microphoneOn
            }
        }

        relaunch()
        openSettings()
        compose.onNode(hasText("Recording") and hasText("${quality}p")).scrollToAndClick()
        compose
            .onNode(hasText("Quality") and hasText("${quality}p"))
            .performScrollTo()
            .assertIsDisplayed()
        compose
            .onNode(hasText("Countdown") and hasText("10 seconds"))
            .performScrollTo()
            .assertIsDisplayed()
        switch("Camera").assertIsOff()
        switch("Microphone").assertIsOff()
        row("Camera position").assertIsNotEnabled()
    }

    @Test
    fun theCornerChosenHereIsTheOneTheRecorderKeeps() {
        launch()
        openSettings()
        row("Recording").scrollToAndClick()
        choose("Camera position", "Bottom right")
        await { runBlocking { app.services.capture.keptBubble() == BubbleSpot.DEFAULT } }

        relaunch()
        compose.waitUntil(10_000) {
            compose.onAllNodes(hasTestTag("recorder-camera")).fetchSemanticsNodes().isNotEmpty()
        }
        openSettings()
        row("Recording").scrollToAndClick()
        compose
            .onNode(hasText("Camera position") and hasText("Bottom right"))
            .performScrollTo()
            .assertIsDisplayed()
    }

    @Test
    fun theCameraDefaultIsScopedToScreenAndStudioRecordings() {
        launch()
        openSettings()
        row("Recording").scrollToAndClick()

        compose
            .onNode(
                hasText("Camera") and
                    hasText("Screen and Studio recordings start with it on") and
                    isToggleable()
            )
            .performScrollTo()
            .assertIsDisplayed()
    }

    @Test
    fun choosingAnOrganisationSwitchesToItAndAMemberCannotEditIt() {
        launch()
        openSettings()
        compose.onNode(hasText("Organisation") and hasText("Cap")).scrollToAndClick()

        compose.waitUntil(10_000) {
            compose.onAllNodes(hasContentDescription("Name")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Cap") and isSelectable()).performScrollTo().assertIsSelected()
        relay.organizationSettingsBody =
            """{"id":"org_acme","name":"Acme Studio","role":"member","canManage":false,"iconUrl":null,"allowedEmailDomain":"acme.com","allowPublicLinkOverride":true,"customDomain":null,"domainVerified":false}"""
        compose.onNode(hasText("Acme Studio") and isSelectable()).scrollToAndClick()
        await { session?.organizationId == "org_acme" }
        compose.onNode(hasText("Acme Studio") and isSelectable()).assertIsSelected()

        val note = hasText("You're a member here. Owners and admins can change these.")
        compose.waitUntil(10_000) { compose.onAllNodes(note).fetchSemanticsNodes().isNotEmpty() }
        compose.onNode(hasContentDescription("Name")).assertDoesNotExist()
        row("Change icon").assertDoesNotExist()
    }

    @Test
    fun organisationAnalyticsOpensFromSettings() {
        launch()
        openSettings()

        row("Analytics").scrollToAndClick()

        row("7 days").assertIsSelected()
    }

    @Test
    fun backFromATopCapReturnsToOrganisationAnalytics() {
        launch()
        openSettings()
        row("Analytics").scrollToAndClick()
        val watched = hasContentDescription("views", substring = true) and hasClickAction()
        compose.waitUntil(10_000) { compose.onAllNodes(watched).fetchSemanticsNodes().isNotEmpty() }

        compose.onAllNodes(watched).onFirst().performScrollTo().performClick()
        compose.waitUntil(10_000) {
            compose.onAllNodes(hasContentDescription("Video")).fetchSemanticsNodes().isNotEmpty()
        }
        Espresso.pressBack()

        row("7 days").assertIsSelected()
    }

    @Test
    fun everySettingIsOnTheFrontPageOrInAbout() {
        launch()
        openSettings()

        listOf(
                "Plan",
                "Recording",
                "Notifications",
                "Captions",
                "Storage",
                "Appearance",
                "Analytics",
                "Help",
                "Send feedback",
                "Sign out",
            )
            .forEach { row(it).performScrollTo().assertIsDisplayed() }

        row("About").scrollToAndClick()
        listOf("App permissions", "Source code", "Privacy policy", "Terms of service").forEach {
            row(it).performScrollTo().assertIsDisplayed()
        }
        row("Open source licences").scrollToAndClick()
        row("whisper.cpp").performScrollTo().assertIsDisplayed()
    }

    @Test
    fun storageFreesOnlyWhatCapCanMakeAgain() {
        val old = app.cacheDir.resolve("exports/finished.mp4")
        checkNotNull(old.parentFile).mkdirs()
        old.writeBytes(ByteArray(2_000_000))
        old.setLastModified(System.currentTimeMillis() - 2 * 60 * 60 * 1000)
        launch()
        openSettings()

        row("Storage").scrollToAndClick()
        row("Clear temporary files").scrollToAndClick()

        await { !old.exists() }
        compose.onNode(hasText("cleared", substring = true)).assertExists()
        await { checkNotNull(app.services.storage.latest.value).temporaryBytes < 1_000_000 }
        row("Clear temporary files").assertDoesNotExist()
    }

    @Test
    fun theFrontPageAndStorageAlwaysShowTheSameSize() {
        launch()
        openSettings()
        val shown = { bytes: Long -> Formatter.formatShortFileSize(app, bytes) }
        val storage = app.services.storage
        await { storage.latest.value != null }
        val before = checkNotNull(storage.latest.value).totalBytes

        scenario.moveToState(Lifecycle.State.CREATED)
        val leftover = app.cacheDir.resolve("exports/while-away.mp4")
        checkNotNull(leftover.parentFile).mkdirs()
        leftover.writeBytes(ByteArray(30_000_000))
        leftover.setLastModified(System.currentTimeMillis() - 2 * 60 * 60 * 1000)
        scenario.moveToState(Lifecycle.State.RESUMED)
        await { checkNotNull(storage.latest.value).totalBytes >= before + 30_000_000 }

        val now = shown(checkNotNull(storage.latest.value).totalBytes)
        compose.onNode(hasText("Storage") and hasText(now)).scrollToAndClick()
        compose.onAllNodes(hasText(now)).onFirst().assertIsDisplayed()
    }

    @Test
    fun aScreenshotOpensAndIsDeletedFromStorageAndNothingWaitsWhenAllIsSent() {
        val picture = Bitmap.createBitmap(200, 400, Bitmap.Config.ARGB_8888)
        val projects = app.services.screenshotProjects
        val id =
            projects.create(200, 400) { picture.compress(Bitmap.CompressFormat.PNG, 100, it) }.id
        val taken = app.madeTitle(MadeKind.Screenshot, projects.takenAt(id))
        launch()
        openSettings()
        row("Storage").scrollToAndClick()

        compose.onNode(hasText("Waiting to upload")).assertDoesNotExist()
        compose.onNode(hasText(taken)).scrollToAndClick()
        compose.onNode(hasText("Open")).performClick()
        compose.onNode(hasText(taken)).assertDoesNotExist()
        Espresso.pressBack()

        Espresso.pressBack()
        row("Sign out").scrollToAndClick()
        val loss = compose.onNode(hasText("1 screenshot will be deleted from this phone for good."))
        compose.waitUntil(10_000) { loss.isDisplayed() }
        compose.onNode(hasText("Cancel")).performClick()
        row("Storage").scrollToAndClick()

        compose.onNode(hasText(taken)).scrollToAndClick()
        compose.onNode(hasText("Delete screenshot")).performClick()
        val question = compose.onNode(hasText("Delete this screenshot?"))
        compose.waitUntil(10_000) { question.isDisplayed() }
        compose.onNode(hasText("Delete screenshot")).performClick()
        await { projects.load(id) == null }
        compose.onNode(hasText(taken)).assertDoesNotExist()
    }
}
