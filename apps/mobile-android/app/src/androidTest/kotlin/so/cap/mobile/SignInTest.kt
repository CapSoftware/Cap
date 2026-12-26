package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.key as compositionKey
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import androidx.core.net.toUri
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.lifecycleScope
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.AuthCallback
import so.cap.kit.CapApi
import so.cap.kit.CapEnvironment
import so.cap.kit.CredentialSnapshot
import so.cap.mobile.app.AppModel
import so.cap.mobile.app.Phase
import so.cap.mobile.app.SignInMemory
import so.cap.mobile.app.credentialStore
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.auth.SignInModel
import so.cap.mobile.features.auth.SignInScreen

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
    private val wrongCode = "That code didn't match. Each code works once, so send a new one."
    private val title = hasText("Record your screen.", substring = true)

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
        if (::scenario.isInitialized) {
            compose.unregisterIdlingResource(requests)
            compose.unregisterIdlingResource(keyboard)
            scenario.close()
        }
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
                Regex("Send a new code in 0:[0-9]{2}").matches(it.text)
            }
        }

    private val anyError =
        SemanticsMatcher("is an error message") { node ->
            node.config.getOrNull(SemanticsProperties.ContentDescription).orEmpty().any {
                it.startsWith("Error:")
            }
        }

    private fun error(message: String) = compose.onNode(hasContentDescription("Error: $message"))

    private fun SemanticsNodeInteraction.scrollToAndClick() =
        performScrollTo().assertIsDisplayed().performClick()

    private fun reachTheCodeStep() {
        reachTheCodeStep(checkNotNull(signIn))
    }

    private fun reachTheCodeStep(signIn: SignInModel) {
        compose.onNode(hasText("Continue with email")).scrollToAndClick()
        compose.onNode(email).performTextInput("richie@cap.so")
        compose.onNode(hasText("Send code")).performClick()
        awaitResponse { signIn.step is SignInModel.Step.Code || signIn.errorMessage != null }
        assertNull("The code request failed", signIn.errorMessage)
        compose.onNode(hasText("Enter the code.")).assertIsDisplayed()
    }

    private fun awaitResponse(ready: () -> Boolean) {
        val answered =
            object : IdlingResource {
                override val isIdleNow: Boolean
                    get() = ready()
            }
        compose.registerIdlingResource(answered)
        try {
            compose.waitForIdle()
        } finally {
            compose.unregisterIdlingResource(answered)
        }
    }

    @Test
    fun signIn() {
        launch()
        compose.onNode(title).assertIsDisplayed()
        compose.onNode(hasText("Continue with email")).assertIsEnabled()
        compose.onNode(hasText("Continue with Apple")).assertDoesNotExist()
        compose.onNode(hasText("Continue with Google")).assertIsEnabled()
        compose.onNode(hasText("Terms")).performScrollTo().assertIsEnabled()
        compose.onNode(hasText("Privacy")).performScrollTo().assertIsEnabled()

        reachTheCodeStep()
        compose.onNode(hasText("Sent to richie@cap.so")).assertIsDisplayed()
        compose.onNode(code and hasStateDescription("Empty")).assertIsDisplayed()
        compose.onNode(hasText("Continue")).assertDoesNotExist()
        compose.onNode(hasText("Send a new code")).assertDoesNotExist()
        compose.onNode(hasText("Open email app")).assertIsEnabled()
        compose.onNode(hasText("Change")).assertIsEnabled()
        assertNull(app.services.vault.credentials)

        compose.onNode(code).performTextInput("123456")

        compose.onNode(hasContentDescription("Account and settings")).assertIsDisplayed()
        assertEquals(richie, app.services.vault.credentials)
        assertEquals(richie, credentialStore(app, app.services.environment).load())
    }

    @Test
    fun systemBackFromEmailReturnsToTheSignInChoices() {
        launch()
        compose.onNode(hasText("Continue with email")).scrollToAndClick()
        compose.onNode(hasText("What's your email?")).assertIsDisplayed()

        Espresso.closeSoftKeyboard()
        Espresso.pressBack()

        compose.onNode(title).assertIsDisplayed()
        compose.onNode(hasText("Continue with email")).performScrollTo().assertIsDisplayed()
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
        compose.onNode(email).performTextInput(".so")
        compose.onNode(anyError).assertDoesNotExist()
        compose.onNode(hasText("Send code")).assertIsEnabled()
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

        compose.onNode(hasText("A new code is on its way.")).performScrollTo().assertIsDisplayed()
        compose.onNode(resendCountdown).assertIsDisplayed()
        compose.onNode(hasText("Send a new code")).assertDoesNotExist()
        compose.onNode(anyError).assertDoesNotExist()
        compose.onNode(code and hasStateDescription("Empty")).assertIsDisplayed()
    }

    @Test
    fun theCodeIsReadOutDigitByDigit() {
        launch()
        reachTheCodeStep()

        compose.onNode(code).performTextInput("12a3")

        compose.onNode(code and hasStateDescription("1 2 3")).assertIsDisplayed()
        compose.onNode(hasText("Checking your code…")).assertDoesNotExist()
        compose.onNode(anyError).assertDoesNotExist()
        assertNull(app.services.vault.credentials)
    }

    @Test
    fun theLastDigitSubmitsOnceAndLocksTheControlsUntilSavingFinishes() {
        val environment = checkNotNull(CapEnvironment.parse(fixture, allowInsecureLocalhost = true))
        check(CapEnvironment.isLocalDevelopmentHost(checkNotNull(fixture.toUri().host)))
        val saving = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val screen = mutableIntStateOf(0)
        var attempts = 0
        lateinit var form: SignInModel
        ActivityScenario.launch(DesignSystemTestActivity::class.java).use { host ->
            host.onActivity { activity ->
                form =
                    SignInModel(
                        api = CapApi(environment, "Cap-Android/test", credentials = { null }),
                        scope = activity.lifecycleScope,
                        memory = SignInMemory(File(app.cacheDir, "unused-sign-in.json")),
                    ) {
                        attempts++
                        saving.complete(Unit)
                        release.await()
                        throw IOException("Session storage unavailable")
                    }
                activity.setContent {
                    CapTheme { compositionKey(screen.intValue) { SignInScreen(form, null) {} } }
                }
            }
            reachTheCodeStep(form)
            compose.onNode(code).performTextInput("12345")
            compose.onNode(code and hasStateDescription("1 2 3 4 5")).assertIsEnabled()
            compose.runOnIdle { assertEquals(0, attempts) }
            compose.onNode(code).performTextInput("6")
            awaitResponse { saving.isCompleted || form.errorMessage != null }
            compose.onNode(hasText("Checking your code…")).assertIsDisplayed()
            compose.onNode(code).assertIsNotEnabled()
            compose.onNode(hasContentDescription("Back")).assertIsNotEnabled()
            compose.onNode(hasText("Change")).assertIsNotEnabled()
            compose.onNode(hasText("Open email app")).assertDoesNotExist()
            compose.onNode(hasText("Send a new code")).assertDoesNotExist()
            release.complete(Unit)
            awaitResponse { form.activity == null }
            val message = "Cap couldn't save your session securely. Try again."
            error(message).performScrollTo().assertIsDisplayed()
            compose.runOnIdle { screen.intValue++ }
            error(message).performScrollTo().assertIsDisplayed()
            compose.onNode(code and hasStateDescription("1 2 3 4 5 6")).assertIsNotEnabled()
            compose.onNode(hasText("Send a new code")).assertIsEnabled()
            compose.runOnIdle { assertEquals(1, attempts) }
        }
    }

    @Test
    fun theDigitsAndBothActionsStayWholeInTheRoomAKeypadLeavesAtTwiceTheTextSize() {
        inTheRoomAKeypadLeavesAtTwiceTheTextSize {
            assertWhole(compose.onNode(code))
            assertWhole(compose.onNode(hasText("Open email app")))
            assertWhole(compose.onNode(hasText("Send a new code in", substring = true)))
            assertTrue(compose.onNode(code).getBoundsInRoot().height >= 56.dp)
        }
    }

    @Test
    fun theWayOutOfAWrongCodeIsInViewAboveTheKeypadAtTwiceTheTextSize() {
        inTheRoomAKeypadLeavesAtTwiceTheTextSize { form ->
            compose.onNode(code).performTextInput("000000")
            awaitResponse { form.codeSpent }

            assertWhole(compose.onNode(hasText("Send a new code")))
            assertWhole(error(wrongCode))
        }
    }

    private fun inTheRoomAKeypadLeavesAtTwiceTheTextSize(check: (SignInModel) -> Unit) {
        val environment = checkNotNull(CapEnvironment.parse(fixture, allowInsecureLocalhost = true))
        lateinit var form: SignInModel
        ActivityScenario.launch(DesignSystemTestActivity::class.java).use { host ->
            host.onActivity { activity ->
                form =
                    SignInModel(
                        api = CapApi(environment, "Cap-Android/test", credentials = { null }),
                        scope = activity.lifecycleScope,
                        memory = SignInMemory(File(app.cacheDir, "unused-sign-in.json")),
                        draft = SignInModel.Draft("richie@cap.so", System.currentTimeMillis()),
                    ) {}
                activity.setContent {
                    val large = Density(LocalDensity.current.density, fontScale = 2f)
                    CompositionLocalProvider(LocalDensity provides large) {
                        CapTheme {
                            Box(
                                Modifier.size(320.dp, 320.dp)
                                    .clipToBounds()
                                    .consumeWindowInsets(WindowInsets.safeDrawing)
                            ) {
                                SignInScreen(form, null) {}
                            }
                        }
                    }
                }
            }
            check(form)
        }
    }

    private fun assertWhole(part: SemanticsNodeInteraction) {
        part.assertIsDisplayed()
        val shown = part.getBoundsInRoot()
        val whole = part.getUnclippedBoundsInRoot()
        assertEquals(whole.height.value, shown.height.value, 0.5f)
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
        compose.onNode(hasText("Send code")).performClick()
        compose.onNode(hasText("Change")).scrollToAndClick()
        compose.onNode(email and hasText("richie@cap.so")).assertIsDisplayed()
        compose.onNode(code).assertDoesNotExist()
    }

    @Test
    fun theCodeStepSurvivesTheActivityBeingRecreated() {
        launch()
        reachTheCodeStep()

        compose.unregisterIdlingResource(keyboard)
        scenario.recreate()
        scenario.onActivity { keyboard = KeyboardSettled(it) }
        compose.registerIdlingResource(keyboard)

        compose.onNode(hasText("Sent to richie@cap.so")).assertIsDisplayed()
        compose.onNode(code).performTextInput("123456")
        compose.onNode(hasContentDescription("Account and settings")).assertIsDisplayed()
    }

    @Test
    fun aPastedEmailGivesItsCode() {
        launch()
        reachTheCodeStep()

        compose
            .onNode(code)
            .performTextInput("Cap 2026. Your code is 123 456. It lasts 10 minutes.")

        compose.onNode(hasContentDescription("Account and settings")).assertIsDisplayed()
        assertEquals(richie, app.services.vault.credentials)
    }

    @Test
    fun whatWorkedLastTimeGoesFirst() {
        launch()
        reachTheCodeStep()
        compose.onNode(code).performTextInput("123456")
        compose.onNode(hasContentDescription("Account and settings")).assertIsDisplayed()
        scenario.onActivity { model.signOut() }
        compose.onNode(title).assertIsDisplayed()

        compose.onNode(hasText("Last time, you used your email.")).assertIsDisplayed()
        val first = compose.onNode(hasText("Continue with email")).fetchSemanticsNode()
        val second = compose.onNode(hasText("Continue with Google")).fetchSemanticsNode()
        assertTrue(first.boundsInRoot.bottom < second.boundsInRoot.top)
    }

    @Test
    fun singleSignOnIsOfferedBesideTheEmailAddress() {
        launch()
        compose.onNode(hasText("Continue with single sign-on")).assertDoesNotExist()

        compose.onNode(hasText("Continue with email")).scrollToAndClick()

        compose.onNode(hasText("Continue with single sign-on")).assertIsEnabled()
    }

    @Test
    fun aRelaunchStaysSignedIn() {
        launch()
        reachTheCodeStep()
        compose.onNode(code).performTextInput("123456")
        compose.onNode(hasContentDescription("Account and settings")).assertIsDisplayed()
        compose.unregisterIdlingResource(requests)
        compose.unregisterIdlingResource(keyboard)
        scenario.close()

        launch()

        compose.onNode(hasContentDescription("Account and settings")).assertIsDisplayed()
        assertEquals(Phase.SignedIn(richie), model.phase.value)
    }

    @Test
    fun signingOutReturnsToSignIn() {
        launch(session = "$key:user_richie")
        compose.onNode(hasContentDescription("Account and settings")).performClick()
        compose.onNode(hasText("Sign out")).scrollToAndClick()
        compose.onNode(hasText("Sign out of Cap?")).assertIsDisplayed()
        compose.onNode(hasText("Cancel")).performClick()
        compose.onNode(hasText("Sign out of Cap?")).assertDoesNotExist()
        compose.onNode(hasText("Sign out")).assertIsDisplayed().performClick()
        compose.onNode(hasText("Sign out") and hasAnyAncestor(isDialog())).performClick()

        compose.onNode(title).assertIsDisplayed()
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
            compose
                .onNode(
                    hasText(
                        "Your session ended. Sign in again. Your recordings are still on this phone."
                    )
                )
                .assertIsDisplayed()
            compose.onNode(hasText("Continue with email")).assertIsEnabled()
        } finally {
            compose.unregisterIdlingResource(signedOut)
        }
        assertNull(app.services.vault.credentials)
    }

    @Test
    fun anAuthCallbackNobodyAskedForIsIgnored() {
        launch()

        deliver(callback)

        compose.onNode(title).assertIsDisplayed()
        assertNull(app.services.vault.credentials)
    }

    @Test
    fun cancellingBrowserSignInRestoresTheChoicesAndIgnoresALateCallback() {
        launch()
        lateinit var url: String
        compose.unregisterIdlingResource(requests)
        try {
            scenario.onActivity { url = checkNotNull(checkNotNull(signIn).startProvider("google")) }
            compose.onNode(hasText("Waiting for your browser…")).assertIsDisplayed()
            compose
                .onNode(hasText("Finish in your browser, then come back to Cap."))
                .assertIsDisplayed()
            compose.onNode(hasText("Continue with Google")).assertDoesNotExist()
            compose.onNode(hasText("Cancel")).scrollToAndClick()
        } finally {
            compose.registerIdlingResource(requests)
        }
        deliver("$callback&state=${AuthCallback.state(url)}")
        val cancelled = hasText("Sign-in was cancelled. Try again when you're ready.")
        compose.onNode(cancelled).assertIsDisplayed()
        compose.onNode(hasText("Continue with Google")).assertIsEnabled()
        compose.onNode(hasText("Continue with email")).scrollToAndClick()
        compose.onNode(cancelled).assertDoesNotExist()
        compose.onNode(email).assertIsDisplayed()
        assertNull(app.services.vault.credentials)
    }

    @Test
    fun anAuthCallbackForASignInThisAppStartedSignsIn() {
        launch()
        lateinit var url: String
        scenario.onActivity { url = checkNotNull(checkNotNull(signIn).startProvider("google")) }

        deliver("$callback&state=${AuthCallback.state(url)}")

        compose.onNode(hasContentDescription("Account and settings")).assertIsDisplayed()
        assertEquals(richie, app.services.vault.credentials)
    }

    @Test
    fun anAuthCallbackWithoutTheStateOfThePendingSignInIsRefused() {
        launch()

        for (link in listOf(callback, "$callback&state=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")) {
            scenario.onActivity { checkNotNull(signIn).startProvider("google") }
            deliver(link)

            compose.onNode(hasText("Continue with Google")).assertIsEnabled()
            compose.onNode(hasText("Continue with email")).assertIsEnabled()
            assertNull(app.services.vault.credentials)
            assertNull(credentialStore(app, app.services.environment).load())
            assertNull(signIn?.activity)
            error("Google sign-in couldn't finish in this browser. Try Chrome, or use your email.")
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

        compose.onNode(title).assertIsDisplayed()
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
