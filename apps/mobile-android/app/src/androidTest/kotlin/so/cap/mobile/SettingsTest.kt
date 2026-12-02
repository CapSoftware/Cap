package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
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
        resetNotifications()
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    private fun resetNotifications() {
        val body =
            JSONObject(
                    mapOf(
                        "comments" to true,
                        "replies" to true,
                        "views" to true,
                        "anonymousViews" to true,
                        "reactions" to true,
                    )
                )
                .toString()
        val request =
            Request.Builder()
                .url("$fixture/api/mobile/user/notification-preferences")
                .header("Authorization", "Bearer $richieKey")
                .patch(body.toRequestBody("application/json".toMediaType()))
                .build()
        OkHttpClient().newCall(request).execute().close()
    }

    private fun serverNotifications(): JSONObject {
        val request =
            Request.Builder()
                .url("$fixture/api/mobile/user/notification-preferences")
                .header("Authorization", "Bearer $richieKey")
                .build()
        return OkHttpClient().newCall(request).execute().use { JSONObject(it.body.string()) }
    }

    private fun launch(session: String = richie) {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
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

    private fun tab(title: String) = compose.onNode(hasText(title) and isSelectable())

    private fun row(title: String) = compose.onNode(hasText(title) and hasClickAction())

    private fun switch(title: String) = compose.onNode(hasText(title) and isToggleable())

    private fun SemanticsNodeInteraction.scrollToAndClick() =
        performScrollTo().assertIsDisplayed().performClick()

    private fun openNotifications() {
        tab("Settings").performClick()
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
        tab("Settings").performClick()

        compose.onNode(hasText("Plan") and hasText("Cap Pro")).assertIsDisplayed()
        compose.onNode(hasText("Recordings up to 5 minutes")).assertDoesNotExist()
        compose.onNode(hasText("Upgrade to Cap Pro")).assertDoesNotExist()
    }

    @Test
    fun aFreeAccountShowsFreeWithoutAnUpgradeLink() {
        launch(session = empty)
        tab("Settings").performClick()

        compose
            .onNode(hasText("Plan") and hasText("Free") and hasText("Recordings up to 5 minutes"))
            .assertIsDisplayed()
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
        tab("Settings").performClick()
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
}
