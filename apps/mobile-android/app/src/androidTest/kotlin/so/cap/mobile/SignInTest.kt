package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.core.net.toUri
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.AuthCallback
import so.cap.kit.CredentialSnapshot
import so.cap.mobile.app.AppModel
import so.cap.mobile.app.Phase
import so.cap.mobile.app.credentialStore
import so.cap.mobile.features.auth.SignInModel

@RunWith(AndroidJUnit4::class)
class SignInTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture =
        InstrumentationRegistry.getArguments().getString("capFixtureUrl") ?: "http://localhost:4310"
    private val key = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e"
    private val richie = CredentialSnapshot(key, "user_richie")
    private val callback = "cap://auth?api_key=$key&user_id=user_richie"
    private val wrongCode = "That code didn't match. Check the email and enter it again."

    private lateinit var scenario: ActivityScenario<MainActivity>
    private lateinit var model: AppModel
    private lateinit var keyboard: KeyboardSettled

    private val signIn: SignInModel?
        get() = (model.phase.value as? Phase.SignedOut)?.signIn

    private val requests =
        object : IdlingResource {
            override val isIdleNow: Boolean
                get() = !model.isSigningOut && signIn?.activity == null
        }

    @Before
    fun forgetTheSession() {
        app.services.vault.clear()
        app.services.firstRun.reset()
    }

    @After
    fun closeTheApp() {
        compose.unregisterIdlingResource(requests)
        compose.unregisterIdlingResource(keyboard)
        scenario.close()
        app.services.vault.clear()
        app.services.firstRun.reset()
    }

    private fun launch(session: String? = null, configure: Intent.() -> Unit = {}) {
        val intent =
            Intent(app, MainActivity::class.java).putExtra(LaunchArguments.API_BASE_URL, fixture)
        if (session != null) intent.putExtra(LaunchArguments.DEBUG_SESSION, session)
        intent.configure()
        scenario = ActivityScenario.launch(intent)
        compose.waitForIdle()
        scenario.onActivity {
            model = ViewModelProvider(it)[AppModel::class.java]
            keyboard = KeyboardSettled(it)
        }
        compose.registerIdlingResource(requests)
        compose.registerIdlingResource(keyboard)
    }

    private val email = hasContentDescription("Email address")
    private val code = hasContentDescription("Verification code")

    private val resendCountdown =
        SemanticsMatcher("counts down to the next code") { node ->
            node.config.getOrNull(SemanticsProperties.Text).orEmpty().any {
                Regex("Nothing yet\\? Ask for a new code in 0:[0-9]{2}").matches(it.text)
            }
        }

    private val anyError =
        SemanticsMatcher("is an error message") { node ->
            node.config.getOrNull(SemanticsProperties.ContentDescription).orEmpty().any {
                it.startsWith("Error:")
            }
        }

    private fun error(message: String) = compose.onNode(hasContentDescription("Error: $message"))

    private fun tab(title: String) = compose.onNode(hasText(title) and isSelectable())

    private fun SemanticsNodeInteraction.scrollToAndClick() =
        performScrollTo().assertIsDisplayed().performClick()

    private fun completeFirstRun() {
        compose.onNode(hasText("Allow what you'll use.")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Screen capture")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Continue")).performScrollTo().performClick()
    }

    private fun reachTheCodeStep() {
        compose.onNode(hasText("Continue with email")).scrollToAndClick()
        compose.onNode(email).performTextInput("richie@cap.so")
        compose.onNode(hasText("Send code")).scrollToAndClick()
        val signIn = checkNotNull(signIn)
        val answered =
            object : IdlingResource {
                override val isIdleNow: Boolean
                    get() = signIn.step is SignInModel.Step.Code || signIn.errorMessage != null
            }
        compose.registerIdlingResource(answered)
        try {
            compose.waitForIdle()
        } finally {
            compose.unregisterIdlingResource(answered)
        }
        assertNull("The code request failed", signIn.errorMessage)
        compose.onNode(hasText("Enter the code")).assertIsDisplayed()
    }

    @Test
    fun signIn() {
        launch()
        compose.onNode(hasText("Stop recording. The link is already copied.")).assertIsDisplayed()
        compose.onNode(hasText("Continue with email")).assertIsEnabled()
        compose.onNode(hasText("Continue with Apple")).assertDoesNotExist()
        compose.onNode(hasText("Continue with Google")).assertIsEnabled()

        reachTheCodeStep()
        compose.onNode(hasText("Sent to richie@cap.so")).assertIsDisplayed()
        compose.onNode(code and hasStateDescription("Empty")).assertIsDisplayed()
        compose.onNode(hasText("Continue")).assertIsNotEnabled()

        compose.onNode(code).performTextInput("123456")

        completeFirstRun()
        tab("Caps").assertIsSelected()
        assertEquals(richie, app.services.vault.credentials)
        assertEquals(richie, credentialStore(app, app.services.environment).load())
    }

    @Test
    fun systemBackFromEmailReturnsToTheSignInChoices() {
        launch()
        compose.onNode(hasText("Continue with email")).scrollToAndClick()
        compose.onNode(hasText("What's your email?")).assertIsDisplayed()

        Espresso.pressBack()

        compose.onNode(hasText("Stop recording. The link is already copied.")).assertIsDisplayed()
        compose.onNode(hasText("Continue with email")).assertIsDisplayed()
    }

    @Test
    fun anInvalidEmailShowsTheMessage() {
        launch()
        compose.onNode(hasText("Continue with email")).scrollToAndClick()
        compose.onNode(email).performTextInput("richie@cap")
        compose.onNode(hasText("Send code")).assertIsNotEnabled()

        compose.onNode(email).performImeAction()

        error("Enter a valid email address.").assertIsDisplayed()
        compose.onNode(hasText("What's your email?")).assertIsDisplayed()
    }

    @Test
    fun aWrongCodeShowsTheMessageAndKeepsTheDigits() {
        launch()
        reachTheCodeStep()

        compose.onNode(code).performTextInput("000000")

        error(wrongCode).assertIsDisplayed()
        compose.onNode(code and hasStateDescription("0 0 0 0 0 0")).assertIsDisplayed()
        compose.onNode(hasText("Send a new code")).assertIsEnabled()
        assertNull(app.services.vault.credentials)
    }

    @Test
    fun resendingAfterAWrongCodeShowsTheConfirmationAndClearsTheDigits() {
        launch()
        reachTheCodeStep()
        compose.onNode(code).performTextInput("000000")
        error(wrongCode).assertIsDisplayed()

        compose.onNode(hasText("Send a new code")).performClick()

        compose.onNode(hasText("New code sent. It lasts 10 minutes.")).assertIsDisplayed()
        compose.onNode(code and hasStateDescription("Empty")).assertIsDisplayed()
    }

    @Test
    fun theCodeIsReadOutDigitByDigit() {
        launch()
        reachTheCodeStep()

        compose.onNode(code).performTextInput("12a3")

        compose.onNode(code and hasStateDescription("1 2 3")).assertIsDisplayed()
    }

    @Test
    fun resendCountsDown() {
        launch()
        reachTheCodeStep()
        compose.onNode(resendCountdown).assertIsDisplayed()
        val signIn = checkNotNull(signIn)
        val ticked =
            object : IdlingResource {
                override val isIdleNow: Boolean
                    get() = signIn.resendRemaining < 30
            }

        compose.registerIdlingResource(ticked)
        compose.onNode(resendCountdown).assertIsDisplayed()
        compose.unregisterIdlingResource(ticked)

        assertTrue(signIn.resendRemaining in 1..29)
    }

    @Test
    fun differentEmailReturnsToTheEmailStepWithTheAddressKept() {
        launch()
        reachTheCodeStep()

        compose.onNode(hasContentDescription("Back")).performClick()

        compose.onNode(hasText("What's your email?")).assertIsDisplayed()
        compose.onNode(email and hasText("richie@cap.so")).assertIsDisplayed()
    }

    @Test
    fun aRelaunchStaysSignedIn() {
        launch()
        reachTheCodeStep()
        compose.onNode(code).performTextInput("123456")
        completeFirstRun()
        tab("Caps").assertIsSelected()
        compose.unregisterIdlingResource(requests)
        compose.unregisterIdlingResource(keyboard)
        scenario.close()

        launch()

        tab("Caps").assertIsSelected()
        assertEquals(Phase.SignedIn(richie), model.phase.value)
    }

    @Test
    fun signingOutReturnsToSignIn() {
        launch(session = "$key:user_richie")
        tab("Settings").performClick()
        val version = app.packageManager.getPackageInfo(app.packageName, 0)
        compose
            .onNode(
                hasText("Version") and
                    hasText("${version.versionName} (${version.longVersionCode})")
            )
            .assertIsDisplayed()

        compose.onNode(hasText("Sign out")).scrollToAndClick()
        compose.onNode(hasText("Sign out of Cap on this device?")).assertIsDisplayed()
        compose.onNode(hasText("Cancel")).performClick()
        compose.onNode(hasText("Sign out of Cap on this device?")).assertDoesNotExist()
        tab("Settings").assertIsSelected()

        compose.onNode(hasText("Sign out")).scrollToAndClick()
        compose.onNode(hasText("Sign out") and hasAnyAncestor(isDialog())).performClick()

        compose.onNode(hasText("Stop recording. The link is already copied.")).assertIsDisplayed()
        compose.onNode(anyError).assertDoesNotExist()
        assertNull(app.services.vault.credentials)
        assertNull(credentialStore(app, app.services.environment).load())
    }

    @Test
    fun aSessionTheServerRejectsReturnsToSignInWithTheNotice() {
        launch(session = "2f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie")
        val signedOut =
            object : IdlingResource {
                override val isIdleNow: Boolean
                    get() = model.phase.value is Phase.SignedOut
            }
        compose.registerIdlingResource(signedOut)
        try {
            error("Your session expired. Sign in again.").assertIsDisplayed()
        } finally {
            compose.unregisterIdlingResource(signedOut)
        }
        assertNull(app.services.vault.credentials)
    }

    @Test
    fun anAuthCallbackNobodyAskedForIsIgnored() {
        launch()

        deliver(callback)

        compose.onNode(hasText("Stop recording. The link is already copied.")).assertIsDisplayed()
        assertNull(app.services.vault.credentials)
    }

    @Test
    fun anAuthCallbackForASignInThisAppStartedSignsIn() {
        launch()
        lateinit var url: String
        scenario.onActivity { url = checkNotNull(checkNotNull(signIn).startProvider("google")) }

        deliver("$callback&state=${AuthCallback.state(url)}")

        completeFirstRun()
        tab("Caps").assertIsSelected()
        assertEquals(richie, app.services.vault.credentials)
    }

    @Test
    fun anAuthCallbackWithoutTheStateOfThePendingSignInIsRefused() {
        launch()

        for (link in listOf(callback, "$callback&state=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")) {
            scenario.onActivity { checkNotNull(signIn).startProvider("google") }
            deliver(link)

            compose
                .onNode(hasText("Stop recording. The link is already copied."))
                .assertIsDisplayed()
            assertNull(app.services.vault.credentials)
            assertNull(credentialStore(app, app.services.environment).load())
            assertNull(signIn?.activity)
            error(
                    "Google sign-in couldn't finish in this browser. Install or turn on Chrome, " +
                        "or sign in with your email."
                )
                .assertIsDisplayed()
        }
    }

    @Test
    fun aLaunchIntentCannotClaimAProviderSignInIsPending() {
        launch {
            action = Intent.ACTION_VIEW
            data = callback.toUri()
            putExtra("pendingProvider", "google")
            putExtra("pendingProviderSince", System.currentTimeMillis())
        }

        compose.onNode(hasText("Stop recording. The link is already copied.")).assertIsDisplayed()
        assertNull(signIn?.activity)
        assertNull(app.services.vault.credentials)
    }

    private fun deliver(url: String) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        scenario.onActivity {
            instrumentation.callActivityOnNewIntent(it, Intent(Intent.ACTION_VIEW, url.toUri()))
        }
    }
}
