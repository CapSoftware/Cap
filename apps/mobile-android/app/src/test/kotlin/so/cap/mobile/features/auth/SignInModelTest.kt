package so.cap.mobile.features.auth

import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import java.io.IOException
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.ApiKeySession
import so.cap.kit.AuthCallback
import so.cap.kit.AuthConfig
import so.cap.kit.CapApi
import so.cap.kit.CapEnvironment
import so.cap.mobile.app.LoopbackServer
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.RememberedSignIn
import so.cap.mobile.app.Reply
import so.cap.mobile.app.SignInMemory

class SignInModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private var server: LoopbackServer? = null
    private val sessions = mutableListOf<ApiKeySession>()
    private var saveFailure: IOException? = null
    private val pending = mutableListOf<SignInModel.Pending?>()
    private var restored: SignInModel.Pending? = null
    private var draft: SignInModel.Draft? = null
    private val memoryFile
        get() = folder.root.resolve("sign-in.json")

    private var saving: CompletableDeferred<Unit>? = null
    private val callback =
        "cap://auth?api_key=0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e&user_id=user_richie"
    private val googleCouldNotFinish =
        "Google sign-in couldn't finish in this browser. Try Chrome, or use your email."
    private val session =
        """{"type":"api_key","apiKey":"0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e","userId":"user_richie"}"""

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun json(body: String, status: Int = 200) =
        Reply(status, mapOf("Content-Type" to "application/json"), body.toByteArray())

    private fun model(handler: (RecordedRequest) -> Reply): SignInModel {
        val started = LoopbackServer.http(handler)
        server = started
        val environment =
            checkNotNull(CapEnvironment.parse(started.origin, allowInsecureLocalhost = true))
        return SignInModel(
            api = CapApi(environment, "Cap-Android/test", credentials = { null }),
            scope = clock.scope,
            memory = SignInMemory(memoryFile, clock.dispatcher),
            now = { WALL_CLOCK + clock.elapsedMillis },
            pending = restored,
            draft = draft,
            onProviderPending = { pending += it },
            onDraft = { draft = it },
            onSession = { session ->
                saving?.await()
                saveFailure?.let { throw it }
                sessions += session
            },
        )
    }

    private fun codeFlow(verify: Reply): (RecordedRequest) -> Reply = { request ->
        if (request.path.endsWith("/verify")) verify else json("""{"success":true}""")
    }

    private suspend fun SignInModel.reachTheCodeStep() {
        email.setTextAndPlaceCursorAtEnd("maya@cap.so")
        checkNotNull(sendCode()).join()
    }

    private val requests: List<RecordedRequest>
        get() = checkNotNull(server).requests

    @Test
    fun anInvalidEmailIsRefusedWithoutARequest() {
        val model = model { json("""{"success":true}""") }
        model.showEmail()
        model.email.setTextAndPlaceCursorAtEnd("maya@cap")

        assertFalse(model.canSubmitEmail)
        assertNull(model.sendCode())

        assertEquals("Enter a valid email address.", model.errorMessage)
        assertEquals(SignInModel.Step.Email, model.step)
        assertTrue(requests.isEmpty())
    }

    @Test
    fun sendingACodeNormalisesTheEmailAndMovesToTheCodeStep() = runBlocking {
        val model = model { json("""{"success":true}""") }
        model.showEmail()
        model.email.setTextAndPlaceCursorAtEnd("  Maya@Cap.so ")

        assertTrue(model.canSubmitEmail)
        checkNotNull(model.sendCode()).join()

        val request = requests.single()
        assertEquals("POST", request.method)
        assertEquals("/api/mobile/session/email/request", request.path)
        assertEquals("""{"email":"maya@cap.so"}""", request.body)
        assertNull(request.headers["authorization"])
        assertEquals(SignInModel.Step.Code("maya@cap.so"), model.step)
        assertNull(model.errorMessage)
        assertNull(model.activity)
    }

    @Test
    fun aSecondSendWhileTheFirstIsInFlightDoesNothing() = runBlocking {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val model = model {
            arrived.complete(Unit)
            runBlocking { release.await() }
            json("""{"success":true}""")
        }
        model.email.setTextAndPlaceCursorAtEnd("maya@cap.so")

        val first = checkNotNull(model.sendCode())
        arrived.await()
        assertEquals(SignInModel.Activity.Email, model.activity)
        assertFalse(model.canSubmitEmail)
        assertNull(model.sendCode())
        assertNull(model.errorMessage)

        release.complete(Unit)
        first.join()
        assertEquals(1, requests.size)
        assertEquals(SignInModel.Step.Code("maya@cap.so"), model.step)
    }

    @Test
    fun aFailedSendStaysOnTheEmailStepWithTheError() = runBlocking {
        val model = model { json("{}", status = 500) }
        model.showEmail()
        model.email.setTextAndPlaceCursorAtEnd("maya@cap.so")

        checkNotNull(model.sendCode()).join()

        assertEquals(SignInModel.Step.Email, model.step)
        assertEquals("Cap is having trouble right now. Try again shortly.", model.errorMessage)
        assertNull(model.activity)
    }

    @Test
    fun differentEmailReturnsToTheEmailStepAndKeepsTheAddress() = runBlocking {
        val model = model { json("""{"success":true}""") }
        model.showEmail()
        model.email.setTextAndPlaceCursorAtEnd("maya@cap.so")
        checkNotNull(model.sendCode()).join()

        model.useDifferentEmail()

        assertEquals(SignInModel.Step.Email, model.step)
        assertEquals("maya@cap.so", model.email.text.toString())
        assertNull(model.errorMessage)
    }

    @Test
    fun differentEmailClearsATypedCode() = runBlocking {
        val model = model(codeFlow(json(session)))
        model.reachTheCodeStep()
        model.code.setTextAndPlaceCursorAtEnd("123")

        model.useDifferentEmail()

        assertEquals("", model.code.text.toString())
    }

    @Test
    fun sendingACodeStartsAThirtySecondCountdown() = runBlocking {
        val model = model(codeFlow(json(session)))
        model.reachTheCodeStep()

        assertEquals(30, model.resendRemaining)
        clock.advance(1.seconds)
        assertEquals(29, model.resendRemaining)
        clock.advance(500.milliseconds)
        assertEquals(29, model.resendRemaining)
        clock.advance(28.seconds)
        assertEquals(1, model.resendRemaining)
        clock.advance(499.milliseconds)
        assertEquals(1, model.resendRemaining)
        clock.advance(1.milliseconds)
        assertEquals(0, model.resendRemaining)
    }

    @Test
    fun resendIsRefusedUntilTheCountdownEnds() = runBlocking {
        val model = model(codeFlow(json(session)))
        model.reachTheCodeStep()

        clock.advance(29.seconds)
        assertNull(model.resend())
        assertEquals(1, requests.size)

        clock.advance(1.seconds)
        model.code.setTextAndPlaceCursorAtEnd("12")
        checkNotNull(model.resend()).join()

        assertEquals(2, requests.size)
        assertEquals("""{"email":"maya@cap.so"}""", requests.last().body)
        assertEquals("", model.code.text.toString())
        assertEquals(30, model.resendRemaining)
        assertNull(model.activity)
    }

    @Test
    fun resendDoesNothingBeforeACodeWasSent() {
        val model = model(codeFlow(json(session)))

        assertNull(model.resend())
        assertTrue(requests.isEmpty())
    }

    @Test
    fun aResentCodeShowsAConfirmationUntilTheCodeIsEdited() = runBlocking {
        val model = model(codeFlow(json(session)))
        model.reachTheCodeStep()
        clock.advance(30.seconds)

        checkNotNull(model.resend()).join()

        assertEquals(SignInModel.CodeNotice.Resent, model.codeNotice)

        model.noteCodeEdited()

        assertNull(model.codeNotice)
    }

    @Test
    fun aFailedResendKeepsTheCodeStepAndShowsTheError() = runBlocking {
        var failing = false
        val model = model {
            if (failing) json("{}", status = 500) else json("""{"success":true}""")
        }
        model.reachTheCodeStep()
        clock.advance(30.seconds)
        failing = true

        checkNotNull(model.resend()).join()

        assertEquals(SignInModel.Step.Code("maya@cap.so"), model.step)
        assertNotNull(model.errorMessage)
        assertEquals(0, model.resendRemaining)
    }

    @Test
    fun verifyNeedsAllSixDigits() = runBlocking {
        val model = model(codeFlow(json(session)))
        model.reachTheCodeStep()
        model.code.setTextAndPlaceCursorAtEnd("12345")

        assertFalse(model.canVerify)
        assertNull(model.verify())

        assertEquals(1, requests.size)
        assertTrue(sessions.isEmpty())
    }

    @Test
    fun aCorrectCodeHandsOverTheSession() = runBlocking {
        val model = model(codeFlow(json(session)))
        model.reachTheCodeStep()
        model.code.setTextAndPlaceCursorAtEnd("123456")

        assertTrue(model.canVerify)
        checkNotNull(model.verify()).join()

        val request = requests.last()
        assertEquals("POST", request.method)
        assertEquals("/api/mobile/session/email/verify", request.path)
        assertEquals("""{"email":"maya@cap.so","code":"123456"}""", request.body)
        assertEquals(
            listOf(ApiKeySession("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie")),
            sessions,
        )
        assertNull(model.errorMessage)
        assertEquals(SignInModel.Activity.Verifying, model.activity)
    }

    @Test
    fun aWrongCodeKeepsTheDigitsAndNeedsANewCode() = runBlocking {
        val model = model(codeFlow(json("{}", status = 403)))
        model.reachTheCodeStep()
        assertEquals(30, model.resendRemaining)
        model.code.setTextAndPlaceCursorAtEnd("654321")

        checkNotNull(model.verify()).join()

        assertTrue(sessions.isEmpty())
        assertEquals("654321", model.code.text.toString())
        assertFalse(model.canVerify)
        assertEquals(0, model.resendRemaining)
        assertEquals(wrongCode, model.errorMessage)
        assertTrue(model.codeSpent)
        assertEquals(SignInModel.Step.Code("maya@cap.so"), model.step)

        model.code.setTextAndPlaceCursorAtEnd("123456")
        assertFalse(model.canVerify)

        checkNotNull(model.resend()).join()
        assertEquals(30, model.resendRemaining)
        assertEquals("", model.code.text.toString())
        assertFalse(model.codeSpent)
        assertNull(model.errorMessage)
    }

    @Test
    fun aSessionThatCannotBeSavedShowsItsOwnMessage() = runBlocking {
        saveFailure = IOException("disk full")
        val model = model(codeFlow(json(session)))
        model.reachTheCodeStep()
        model.code.setTextAndPlaceCursorAtEnd("123456")

        checkNotNull(model.verify()).join()

        assertEquals("Cap couldn't save your session securely. Try again.", model.errorMessage)
        assertEquals("123456", model.code.text.toString())
        assertNull(model.activity)
    }

    @Test
    fun bothProvidersAreOfferedUntilTheServerSaysOtherwise() = runBlocking {
        val model = model {
            json(
                """{"appleAuthAvailable":false,"googleAuthAvailable":true,"workosAuthAvailable":false}"""
            )
        }
        assertEquals(AuthConfig.FALLBACK, model.config)

        model.loadConfig().join()

        val request = requests.single()
        assertEquals("GET", request.method)
        assertEquals("/api/mobile/session/config", request.path)
        assertEquals(
            AuthConfig(
                appleAuthAvailable = false,
                googleAuthAvailable = true,
                workosAuthAvailable = false,
            ),
            model.config,
        )
    }

    @Test
    fun aConfigThatCannotBeLoadedKeepsBothProviders() = runBlocking {
        val model = model { json("{}", status = 500) }

        model.loadConfig().join()

        assertEquals(AuthConfig.FALLBACK, model.config)
        assertNull(model.errorMessage)
    }

    @Test
    fun startingAProviderSignInGivesTheAddressToOpen() {
        val model = model { json("{}") }

        val url = checkNotNull(model.startProvider("google"))

        assertEquals(
            "${checkNotNull(server).origin}/api/mobile/session/request" +
                "?redirectUri=cap%3A%2F%2Fauth&provider=google&state=${AuthCallback.state(url)}",
            url,
        )
        assertEquals(SignInModel.Activity.Provider("google"), model.activity)
        assertNull(model.startProvider("apple"))
        assertEquals(SignInModel.Activity.Provider("google"), model.activity)
        assertTrue(requests.isEmpty())
    }

    @Test
    fun aProviderSignInIsRefusedWhileACodeIsBeingSent() = runBlocking {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val model = model {
            arrived.complete(Unit)
            runBlocking { release.await() }
            json("""{"success":true}""")
        }
        model.email.setTextAndPlaceCursorAtEnd("maya@cap.so")
        val sending = checkNotNull(model.sendCode())
        arrived.await()

        assertNull(model.startProvider("google"))
        assertEquals(SignInModel.Activity.Email, model.activity)

        release.complete(Unit)
        sending.join()
    }

    @Test
    fun aCallbackWithASessionHandsItOver() {
        val model = model { json("{}") }
        model.startProvider("google")

        model.finishProvider(callback, fromAuthTab = true)

        assertEquals(
            listOf(ApiKeySession("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie")),
            sessions,
        )
        assertEquals(SignInModel.Activity.Verifying, model.activity)
        assertNull(model.errorMessage)
    }

    @Test
    fun aRestoredProviderSignInAcceptsItsCallback() {
        restored = SignInModel.Pending("google", "restored-state-0123456789")
        val model = model { json("{}") }

        assertEquals(SignInModel.Activity.Provider("google"), model.activity)
        model.finishProvider("$callback&state=restored-state-0123456789", fromAuthTab = false)

        assertEquals(1, sessions.size)
        assertEquals(SignInModel.Activity.Verifying, model.activity)
        assertEquals(listOf<SignInModel.Pending?>(null), pending)
    }

    @Test
    fun aLinkIsAcceptedOnlyWithTheStateOfThePendingSignIn() {
        val model = model { json("{}") }
        val refused =
            listOf(
                callback,
                "$callback&state=wrong-state-0123456789",
                "cap://auth?error_description=Access%20denied",
            )

        for (link in refused) {
            model.startProvider("google")
            assertNull(model.finishProvider(link, fromAuthTab = false))
            assertNull(model.activity)
            assertEquals(googleCouldNotFinish, model.errorMessage)
        }
        assertTrue(sessions.isEmpty())

        val state = checkNotNull(AuthCallback.state(checkNotNull(model.startProvider("google"))))
        model.finishProvider("$callback&state=$state", fromAuthTab = false)

        assertEquals(1, sessions.size)
        assertEquals(SignInModel.Activity.Verifying, model.activity)
        assertNull(model.finishProvider("$callback&state=$state", fromAuthTab = false))
        assertEquals(1, sessions.size)
    }

    @Test
    fun aRefusedLinkEndsTheSignInAndNamesTheProvider() {
        val model = model { json("{}") }
        model.startProvider("apple")

        assertNull(model.finishProvider(callback, fromAuthTab = false))

        assertNull(model.activity)
        assertEquals(
            "Apple sign-in couldn't finish in this browser. Try Chrome, or use your email.",
            model.errorMessage,
        )
        assertEquals("apple", pending.first()?.provider)
        assertNull(pending.last())
        assertNull(model.finishProvider(callback, fromAuthTab = true))
        assertTrue(sessions.isEmpty())
    }

    @Test
    fun aLinkWithNoProviderSignInPendingSaysNothing() {
        val model = model { json("{}") }

        assertNull(model.finishProvider(callback, fromAuthTab = false))
        assertNull(model.finishProvider("$callback&state=wrong-state-0123456789", false))

        assertNull(model.activity)
        assertNull(model.errorMessage)
        assertTrue(pending.isEmpty())
    }

    @Test
    fun eachProviderSignInSendsAFreshStateAndReportsIt() {
        val model = model { json("{}") }
        val first = checkNotNull(AuthCallback.state(checkNotNull(model.startProvider("google"))))
        model.cancelProvider()
        val second = checkNotNull(AuthCallback.state(checkNotNull(model.startProvider("google"))))

        assertNotEquals(first, second)
        assertTrue(second, Regex("[A-Za-z0-9_-]{32}").matches(second))
        assertEquals(
            listOf(
                SignInModel.Pending("google", first),
                null,
                SignInModel.Pending("google", second),
            ),
            pending,
        )
    }

    @Test
    fun thePendingProviderIsReportedUntilTheSignInEnds() {
        val model = model { json("{}") }

        model.startProvider("google")
        model.cancelProvider()
        model.startProvider("apple")
        model.failProvider()
        model.startProvider("google")
        model.finishProvider("cap://auth?error_description=Access%20denied", fromAuthTab = true)
        model.cancelProvider()
        model.failProvider()

        assertEquals(
            listOf("google", null, "apple", null, "google", null),
            pending.map { it?.provider },
        )
    }

    @Test
    fun aCallbackWithNoProviderSignInPendingIsIgnored() {
        val model = model { json("{}") }

        model.finishProvider(callback, fromAuthTab = true)
        model.finishProvider("cap://auth?error_description=Access%20denied", fromAuthTab = true)

        assertTrue(sessions.isEmpty())
        assertNull(model.errorMessage)
    }

    @Test
    fun aCallbackIsAcceptedOnlyOncePerSignIn() {
        val model = model { json("{}") }
        model.startProvider("google")

        model.finishProvider(callback, fromAuthTab = true)
        model.finishProvider(callback, fromAuthTab = true)

        assertEquals(1, sessions.size)
    }

    @Test
    fun aProviderSignInStaysBusyWhileItsSessionIsSaved() = runBlocking {
        val release = CompletableDeferred<Unit>()
        saving = release
        val model = model { json("{}") }
        model.startProvider("google")

        val finishing = checkNotNull(model.finishProvider(callback, fromAuthTab = true))
        assertEquals(SignInModel.Activity.Verifying, model.activity)
        assertNull(model.finishProvider(callback, fromAuthTab = true))
        model.cancelProvider()
        assertNull(model.startProvider("apple"))
        assertEquals(SignInModel.Activity.Verifying, model.activity)

        release.complete(Unit)
        finishing.join()

        assertEquals(1, sessions.size)
        assertEquals(SignInModel.Activity.Verifying, model.activity)
        assertNull(model.errorMessage)
    }

    @Test
    fun aCallbackAfterTheBrowserWasClosedIsIgnored() {
        val model = model { json("{}") }
        model.startProvider("apple")

        model.cancelProvider()
        assertNull(model.activity)
        assertNull(model.errorMessage)
        model.finishProvider(callback, fromAuthTab = true)

        assertTrue(sessions.isEmpty())
    }

    @Test
    fun aCallbackCarryingAProviderErrorShowsIt() {
        val model = model { json("{}") }
        model.startProvider("google")

        model.finishProvider("cap://auth?error_description=Access%20denied", fromAuthTab = true)

        assertEquals("Access denied", model.errorMessage)
        assertNull(model.activity)
        assertTrue(sessions.isEmpty())
    }

    @Test
    fun aCallbackWithoutAPlausibleSessionShowsTheMessage() {
        val model = model { json("{}") }
        model.startProvider("google")

        model.finishProvider("cap://auth?api_key=nope&user_id=user_richie", fromAuthTab = true)

        assertEquals("Sign in did not return a Cap session. Try again.", model.errorMessage)
        assertNull(model.activity)
        assertTrue(sessions.isEmpty())
    }

    @Test
    fun aProviderSessionThatCannotBeSavedShowsItsOwnMessage() {
        saveFailure = IOException("disk full")
        val model = model { json("{}") }
        model.startProvider("google")

        model.finishProvider(callback, fromAuthTab = true)

        assertEquals("Cap couldn't save your session securely. Try again.", model.errorMessage)
        assertNull(model.activity)
    }

    @Test
    fun aBrowserThatCannotBeOpenedShowsTheMessage() {
        val model = model { json("{}") }
        model.startProvider("google")

        model.failProvider()

        assertEquals(
            "Your browser didn't open. Check that one is turned on and try again.",
            model.errorMessage,
        )
        assertNull(model.activity)
    }

    @Test
    fun aBrowserFailureWithNoProviderSignInPendingSaysNothing() {
        val model = model { json("{}") }

        model.failProvider()

        assertNull(model.errorMessage)
    }

    private fun messageAfterSending(status: Int): String? = runBlocking {
        val model = model { json("{}", status) }
        model.email.setTextAndPlaceCursorAtEnd("maya@cap.so")
        checkNotNull(model.sendCode()).join()
        model.errorMessage
    }

    private fun messageAfterVerifying(status: Int): String? = runBlocking {
        draft = null
        val model = model(codeFlow(json("{}", status)))
        model.reachTheCodeStep()
        model.code.setTextAndPlaceCursorAtEnd("654321")
        checkNotNull(model.verify()).join()
        model.errorMessage
    }

    private val wrongCode = "That code didn't match. Each code works once, so send a new one."

    @Test
    fun aRateLimitHasItsOwnMessageOnBothSteps() {
        val message = "Too many attempts. Wait a few minutes and try again."

        assertEquals(message, messageAfterSending(429))
        assertEquals(message, messageAfterVerifying(429))
    }

    @Test
    fun aRefusedCodeSaysTheCodeDidNotWork() {
        assertEquals(wrongCode, messageAfterVerifying(403))
        assertEquals(wrongCode, messageAfterVerifying(404))
        assertEquals(wrongCode, messageAfterVerifying(400))
    }

    @Test
    fun anEmailThatCannotUseACodeIsToldToTryAnotherOption() {
        assertEquals(
            "This email can't sign in with a code. Try another way to sign in.",
            messageAfterSending(403),
        )
    }

    @Test
    fun anEmailTheServerRejectsIsCalledInvalid() {
        assertEquals("Enter a valid email address.", messageAfterSending(400))
    }

    @Test
    fun otherFailuresKeepTheGeneralMessages() {
        assertEquals(
            "This couldn't be found. It may have been deleted or moved.",
            messageAfterSending(404),
        )
        assertEquals(
            "Cap is having trouble right now. Try again shortly.",
            messageAfterVerifying(503),
        )
    }

    @Test
    fun aFailedResendUsesTheRequestMessages() = runBlocking {
        var status = 200
        val model = model { json("""{"success":true}""", status) }
        model.reachTheCodeStep()
        clock.advance(30.seconds)
        status = 403

        checkNotNull(model.resend()).join()

        assertEquals(
            "This email can't sign in with a code. Try another way to sign in.",
            model.errorMessage,
        )
    }

    @Test
    fun aCodeExpiresAfterTenMinutes() = runBlocking {
        val model = model(codeFlow(json(session)))
        model.reachTheCodeStep()

        clock.advance(10.minutes - 1.milliseconds)
        assertNull(model.errorMessage)
        clock.advance(1.milliseconds)

        assertEquals("That code has expired. Send a new one.", model.errorMessage)
        assertTrue(model.codeSpent)
        assertTrue(model.canResend)
    }

    @Test
    fun aCodeStepComesBackWithWhatIsLeftOfItsCountdown() = runBlocking {
        model(codeFlow(json(session))).reachTheCodeStep()
        clock.advance(12.seconds)
        server?.close()

        val restored = model(codeFlow(json(session)))

        assertEquals(SignInModel.Step.Code("maya@cap.so"), restored.step)
        assertEquals("maya@cap.so", restored.email.text.toString())
        assertEquals(18, restored.resendRemaining)
        restored.code.setTextAndPlaceCursorAtEnd("123456")
        checkNotNull(restored.verify()).join()
        assertEquals(1, sessions.size)
    }

    @Test
    fun aCodeStepThatComesBackTooLateSaysTheCodeExpired() {
        draft = SignInModel.Draft("maya@cap.so", WALL_CLOCK - 11.minutes.inWholeMilliseconds)

        val restored = model(codeFlow(json(session)))

        assertEquals(SignInModel.Step.Code("maya@cap.so"), restored.step)
        assertEquals("That code has expired. Send a new one.", restored.errorMessage)
        assertTrue(restored.canResend)
    }

    @Test
    fun aHalfTypedAddressComesBack() {
        val first = model { json("{}") }
        first.showEmail()
        first.noteEmailEdited("richie@")
        server?.close()

        val restored = model { json("{}") }

        assertEquals(SignInModel.Step.Email, restored.step)
        assertEquals("richie@", restored.email.text.toString())
        restored.showSignInOptions()
        assertNull(draft)
    }

    @Test
    fun sendingToTheSameAddressAgainReturnsToTheCodeAlreadyOnItsWay() = runBlocking {
        val model = model(codeFlow(json(session)))
        model.reachTheCodeStep()
        clock.advance(10.seconds)
        model.useDifferentEmail()

        assertNull(model.sendCode())

        assertEquals(SignInModel.Step.Code("maya@cap.so"), model.step)
        assertEquals(20, model.resendRemaining)
        assertEquals(1, requests.size)

        model.useDifferentEmail()
        model.email.setTextAndPlaceCursorAtEnd("other@cap.so")
        checkNotNull(model.sendCode()).join()
        assertEquals(SignInModel.Step.Code("other@cap.so"), model.step)
        assertEquals(2, requests.size)
    }

    @Test
    fun aServerFailureWhileCheckingLetsTheSameCodeBeTriedAgain() = runBlocking {
        val model = model(codeFlow(json("{}", status = 503)))
        model.reachTheCodeStep()
        model.code.setTextAndPlaceCursorAtEnd("123456")

        checkNotNull(model.verify()).join()

        assertEquals("123456", model.code.text.toString())
        assertFalse(model.codeSpent)
        assertTrue(model.canVerify)
    }

    @Test
    fun theLastMethodAndAddressAreRememberedOnceTheyWork() = runBlocking {
        val model = model(codeFlow(json(session)))
        assertNull(model.lastMethod)
        model.reachTheCodeStep()
        assertEquals(RememberedSignIn(), SignInMemory(memoryFile).remembered)
        model.code.setTextAndPlaceCursorAtEnd("123456")
        checkNotNull(model.verify()).join()
        server?.close()
        draft = null

        val next = model { json("{}") }
        assertEquals(SignInModel.EMAIL, next.lastMethod)
        assertEquals("maya@cap.so", next.email.text.toString())
        next.startProvider(SignInModel.SSO)
        checkNotNull(next.finishProvider(callback, fromAuthTab = true)).join()

        assertEquals(SignInModel.SSO, SignInMemory(memoryFile).remembered.method)
        assertNull(SignInMemory(memoryFile).remembered.email)
    }

    @Test
    fun theLastKnownConfigIsUsedBeforeTheServerAnswers() = runBlocking {
        val config =
            """{"appleAuthAvailable":false,"googleAuthAvailable":false,"workosAuthAvailable":true}"""
        model { json(config) }.loadConfig().join()
        server?.close()

        assertFalse(model { json("{}") }.config.googleAuthAvailable)
    }

    @Test
    fun aProviderIsRefusedOfflineAndTheConfigIsLoadedOnceBack() = runBlocking {
        val asked = CompletableDeferred<Unit>()
        val model = model {
            asked.complete(Unit)
            json("{}")
        }
        model.noteOnline(false)

        assertTrue(model.offline)
        assertEquals(0, model.offlineTries)
        assertNull(model.startProvider("google"))
        assertNull(model.startProvider("google"))
        assertNull(model.activity)
        assertEquals(2, model.offlineTries)
        assertTrue(requests.isEmpty())

        model.noteOnline(true)
        assertEquals(0, model.offlineTries)
        asked.await()
        assertNotNull(model.startProvider("google"))
    }

    @Test
    fun whatFailedForWantOfAConnectionIsForgottenOnceBack() = runBlocking {
        val model = model { json("{}") }
        checkNotNull(server).close()
        model.email.setTextAndPlaceCursorAtEnd("maya@cap.so")

        checkNotNull(model.sendCode()).join()
        val offline = model.errorMessage
        assertNotNull(offline)

        model.noteOnline(false)
        checkNotNull(model.sendCode()).join()
        assertNull(model.errorMessage)
        assertEquals(1, model.offlineTries)

        model.noteOnline(true)
        assertNull(model.errorMessage)
        assertEquals(0, model.offlineTries)
    }

    @Test
    fun aRefusedSingleSignOnIsNamed() {
        val model = model { json("{}") }
        model.startProvider(SignInModel.SSO)

        model.finishProvider(callback, fromAuthTab = false)

        assertEquals(
            googleCouldNotFinish.replace("Google sign-in", "Single sign-on"),
            model.errorMessage,
        )
    }

    private companion object {
        const val WALL_CLOCK = 1_800_000_000_000L
    }
}
