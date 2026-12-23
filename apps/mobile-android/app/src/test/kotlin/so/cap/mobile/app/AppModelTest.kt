package so.cap.mobile.app

import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.lifecycle.SavedStateHandle
import java.io.File
import java.io.IOException
import javax.crypto.KeyGenerator
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.minutes
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.encodeToString
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.ApiKeySession
import so.cap.kit.AuthCallback
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapEnvironment
import so.cap.kit.CapId
import so.cap.kit.CapJson
import so.cap.kit.CredentialSnapshot
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingUploads
import so.cap.kit.UploadEngine
import so.cap.mobile.features.auth.SignInModel

class AppModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val session = ApiKeySession("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie")
    private val credentials = CredentialSnapshot(session.apiKey, session.userId)
    private val callback = "cap://auth?api_key=${session.apiKey}&user_id=${session.userId}"
    private val clock = ModelClock()

    private var server: LoopbackServer? = null
    private var apiServer: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
        apiServer?.close()
    }

    private fun serve(handler: (RecordedRequest) -> Reply): CapEnvironment {
        val started = LoopbackServer.http(handler)
        server = started
        return checkNotNull(CapEnvironment.parse(started.origin, allowInsecureLocalhost = true))
    }

    private fun json(body: String, status: Int = 200) =
        Reply(status, mapOf("Content-Type" to "application/json"), body.toByteArray())

    private val rejectedSessions = Channel<CredentialSnapshot>(capacity = 4)
    private var removals = 0
    private val removed = CompletableDeferred<Unit>()

    private fun api(vault: CredentialVault, environment: CapEnvironment) =
        CapApi(
            environment,
            "Cap-Android/test",
            credentials = { vault.credentials },
            onUnauthorized = { rejectedSessions.trySend(it) },
        )

    private val saved = SavedStateHandle()
    private var wallClock = 1_800_000_000_000L

    private fun model(
        vault: CredentialVault,
        api: CapApi = api(vault, CapEnvironment.PRODUCTION),
        removeLocalData: suspend () -> Unit = {
            removals += 1
            removed.complete(Unit)
        },
        io: CoroutineDispatcher = Dispatchers.IO,
        discardUnfinishedRecordings: suspend () -> Unit = {},
    ) =
        AppModel(
            vault,
            api,
            clock.scope,
            rejectedSessions.receiveAsFlow(),
            removeLocalData = removeLocalData,
            saved = saved,
            memory = SignInMemory(folder.root.resolve("sign-in.json")),
            now = { wallClock },
            discardUnfinishedRecordings = discardUnfinishedRecordings,
            io = io,
        )

    private fun signIn(model: AppModel) = (model.phase.value as Phase.SignedOut).signIn

    private fun model(vault: CredentialVault, environment: CapEnvironment) =
        model(vault, api(vault, environment))

    private fun emailSignIn(request: RecordedRequest): Reply =
        if (request.path.endsWith("/verify")) {
            json("""{"type":"api_key","apiKey":"${session.apiKey}","userId":"${session.userId}"}""")
        } else {
            json("""{"success":true}""")
        }

    private suspend fun typeTheCode(model: AppModel): SignInModel {
        val signIn = (model.phase.value as Phase.SignedOut).signIn
        signIn.email.setTextAndPlaceCursorAtEnd("richie@cap.so")
        checkNotNull(signIn.sendCode()).join()
        signIn.code.setTextAndPlaceCursorAtEnd("123456")
        checkNotNull(signIn.verify()).join()
        return signIn
    }

    @Test
    fun startsSignedOutWithNoSavedSession() {
        val model = model(SessionFiles(folder.root).vault())

        assertNull((model.phase.value as Phase.SignedOut).notice)
    }

    @Test
    fun startsSignedInWithTheSavedSession() {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)

        val model = model(files.vault())

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
    }

    @Test
    fun completingSignInSavesTheSessionAndSignsIn() {
        val files = SessionFiles(folder.root)
        val model = model(files.vault())

        runBlocking { model.completeSignIn(session) }

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(Phase.SignedIn(credentials), model(files.vault()).phase.value)
    }

    @Test
    fun theSessionIsSavedAwayFromTheCallingThread() {
        val key = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
        val keyThreads = mutableListOf<Thread>()
        val store =
            CredentialStore(File(folder.root, "session"), "https://cap.so") {
                synchronized(keyThreads) { keyThreads += Thread.currentThread() }
                key
            }
        val model = model(CredentialVault(store))

        runBlocking { model.completeSignIn(session) }

        val saver = synchronized(keyThreads) { keyThreads.last() }
        assertTrue(saver != Thread.currentThread())
        assertTrue(saver.name, saver.name.startsWith("DefaultDispatcher-worker"))
        assertEquals(Phase.SignedIn(credentials), model.phase.value)
    }

    @Test
    fun aSessionThatCannotBeSavedLeavesTheAppSignedOut() {
        val files = SessionFiles(File(folder.root, "missing"))
        val vault = files.vault()
        val model = model(vault)

        assertThrows(IOException::class.java) { runBlocking { model.completeSignIn(session) } }

        assertTrue(model.phase.value is Phase.SignedOut)
        assertNull(vault.credentials)
    }

    @Test
    fun anEmailCodeSignsTheAppInAndSavesTheSession() = runBlocking {
        val files = SessionFiles(folder.root)
        val model = model(files.vault(), serve(::emailSignIn))

        typeTheCode(model)

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(credentials, files.store().load())
    }

    @Test
    fun anEmailCodeWhoseSessionCannotBeSavedStaysSignedOutWithTheMessage() = runBlocking {
        val vault = SessionFiles(File(folder.root, "missing")).vault()
        val model = model(vault, serve(::emailSignIn))

        val signIn = typeTheCode(model)

        assertTrue(model.phase.value is Phase.SignedOut)
        assertEquals("Cap couldn't save your session securely. Try again.", signIn.errorMessage)
        assertNull(vault.credentials)
    }

    @Test
    fun anAuthCallbackSignsInWhileAProviderSignInIsPending() = runBlocking {
        val files = SessionFiles(folder.root)
        val model = model(files.vault())
        val url = checkNotNull(signIn(model).startProvider("google"))

        checkNotNull(model.open("$callback&state=${AuthCallback.state(url)}")).join()

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(credentials, files.store().load())
    }

    @Test
    fun anAuthTabResultIsTrustedButALinkNeedsTheState() = runBlocking {
        val files = SessionFiles(folder.root)
        val model = model(files.vault())
        for (link in listOf(callback, "$callback&state=wrong-state-0123456789")) {
            signIn(model).startProvider("google")
            assertNull(model.open(link))
            assertNull(signIn(model).activity)
            assertEquals(
                "Google sign-in couldn't finish in this browser. Install or turn on Chrome, " +
                    "or sign in with your email.",
                signIn(model).errorMessage,
            )
        }
        assertNull(files.store().load())

        signIn(model).startProvider("google")
        checkNotNull(model.finishAuthTab(callback)).join()

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(credentials, files.store().load())
        assertTrue(saved.keys().isEmpty())
    }

    @Test
    fun aSavedProviderWithoutAStateIsNotRestored() {
        saved["pendingProvider"] = "google"
        saved["pendingProviderSince"] = wallClock

        val model = model(SessionFiles(folder.root).vault())
        model.open(callback)

        assertNull(signIn(model).activity)
        assertTrue(model.phase.value is Phase.SignedOut)
        assertTrue(saved.keys().isEmpty())
    }

    @Test
    fun aProviderSignInSurvivesTheProcessBeingRecreated() = runBlocking {
        val files = SessionFiles(folder.root)
        val url = checkNotNull(signIn(model(files.vault())).startProvider("google"))
        wallClock += 9.minutes.inWholeMilliseconds

        val recreated = model(files.vault())
        assertEquals(SignInModel.Activity.Provider("google"), signIn(recreated).activity)
        checkNotNull(recreated.open("$callback&state=${AuthCallback.state(url)}")).join()

        assertEquals(Phase.SignedIn(credentials), recreated.phase.value)
        assertEquals(credentials, files.store().load())
        assertTrue(saved.keys().isEmpty())
    }

    @Test
    fun aProviderSignInOlderThanTenMinutesIsNotRestored() {
        val files = SessionFiles(folder.root)
        val url = checkNotNull(signIn(model(files.vault())).startProvider("google"))
        wallClock += 10.minutes.inWholeMilliseconds + 1

        val recreated = model(files.vault())
        recreated.open("$callback&state=${AuthCallback.state(url)}")

        assertNull(signIn(recreated).activity)
        assertTrue(recreated.phase.value is Phase.SignedOut)
        assertNull(files.store().load())
        assertTrue(saved.keys().isEmpty())
    }

    @Test
    fun aProviderSignInStampedInTheFutureIsNotRestored() {
        val files = SessionFiles(folder.root)
        signIn(model(files.vault())).startProvider("google")
        wallClock -= 1

        val recreated = model(files.vault())

        assertNull(signIn(recreated).activity)
        assertTrue(saved.keys().isEmpty())
    }

    @Test
    fun theSavedProviderIsClearedWhenTheSignInEnds() {
        val model = model(SessionFiles(folder.root).vault())
        val signIn = signIn(model)

        val url = checkNotNull(signIn.startProvider("google"))
        assertEquals("google", saved.get<String>("pendingProvider"))
        assertEquals(AuthCallback.state(url), saved.get<String>("pendingProviderState"))
        assertEquals(wallClock, saved.get<Long>("pendingProviderSince"))
        signIn.cancelProvider()
        assertTrue(saved.keys().isEmpty())

        signIn.startProvider("apple")
        signIn.failProvider()
        assertTrue(saved.keys().isEmpty())

        signIn.startProvider("google")
        model.finishAuthTab("cap://auth?error_description=Access%20denied")
        assertTrue(saved.keys().isEmpty())
        assertNull(model(SessionFiles(folder.root).vault()).let(::signIn).activity)
    }

    @Test
    fun anAuthCallbackNobodyAskedForIsIgnored() {
        val files = SessionFiles(folder.root)
        val model = model(files.vault())

        model.open(callback)

        assertTrue(model.phase.value is Phase.SignedOut)
        assertNull(files.store().load())
    }

    @Test
    fun anAuthCallbackWhileSignedInDoesNotReplaceTheSession() {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)
        val model = model(files.vault())

        model.open("cap://auth?api_key=1f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e&user_id=user_empty")

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(credentials, files.store().load())
    }

    @Test
    fun aLinkThatIsNotAnAuthCallbackDoesNotEndAPendingSignIn() {
        val model = model(SessionFiles(folder.root).vault())
        val signIn = (model.phase.value as Phase.SignedOut).signIn
        signIn.startProvider("google")

        model.open("cap://s/abc123?api_key=${session.apiKey}&user_id=${session.userId}")
        model.open("https://cap.so/auth?api_key=${session.apiKey}&user_id=${session.userId}")

        assertEquals(SignInModel.Activity.Provider("google"), signIn.activity)
        assertTrue(model.phase.value is Phase.SignedOut)
    }

    @Test
    fun aShareLinkWaitsToBeOpenedWithItsTimeAndComment() {
        val model = model(SessionFiles(folder.root).vault())

        model.open("cap://s/abc123?t=30&comment=cmt_1")

        val link = checkNotNull(model.pendingShareLink)
        assertEquals("abc123", link.id.rawValue)
        assertEquals(30.0, checkNotNull(link.startTime), 0.0)
        assertEquals("cmt_1", link.commentId)
    }

    @Test
    fun aRecorderLinkWaitsForTheRecorderToOpen() {
        val model = model(SessionFiles(folder.root).vault())

        model.open("cap://record/instant/start")

        assertEquals(
            DeepLink.OpenRecorder(RecorderLaunchMode.INSTANT, start = true),
            model.pendingRecorderLaunch,
        )
    }

    @Test
    fun anAuthCallbackIsNotAShareLink() {
        val model = model(SessionFiles(folder.root).vault())

        model.open("cap://auth?api_key=${session.apiKey}&user_id=${session.userId}")

        assertNull(model.pendingShareLink)
    }

    @Test
    fun aSessionTheServerRejectsSignsOutWithTheNotice() = runBlocking {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)
        val vault = files.vault()
        val api = api(vault, serve { json("{}", status = 401) })
        val model = model(vault, api)

        val failure = runCatching { api.bootstrap() }.exceptionOrNull()

        assertEquals(CapApiError.Unauthorized, (failure as CapApiException).error)
        val phase = model.phase.value as Phase.SignedOut
        assertEquals(
            "Your session ended. Sign in again. Your recordings are still on this phone.",
            phase.notice,
        )
        assertEquals(
            "Bearer ${session.apiKey}",
            checkNotNull(server).requests.single().headers["authorization"],
        )
        assertNull(vault.credentials)
        assertNull(files.store().load())
        assertEquals(0, removals)
    }

    @Test
    fun aRejectionOfAnEarlierSessionLeavesTheCurrentOneAlone() {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)
        val model = model(files.vault())

        rejectedSessions.trySend(
            CredentialSnapshot("1f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_empty")
        )

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(credentials, files.store().load())
        assertEquals(0, removals)
    }

    @Test
    fun signingInAgainAfterARejectedSessionWorks() {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)
        val model = model(files.vault())
        rejectedSessions.trySend(credentials)
        assertTrue(model.phase.value is Phase.SignedOut)

        runBlocking { model.completeSignIn(session) }

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(credentials, files.store().load())
    }

    @Test
    fun someoneElseSigningInAfterARejectedSessionWaitsForItsDataToBeRemoved() = runBlocking {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)
        val vault = files.vault()
        val removing = CompletableDeferred<Unit>()
        var sessionSavedDuringRemoval = false
        val model =
            model(
                vault,
                removeLocalData = {
                    removing.await()
                    sessionSavedDuringRemoval = vault.credentials != null
                    removals += 1
                },
                io = clock.dispatcher,
            )
        rejectedSessions.trySend(credentials)
        val other = ApiKeySession("1f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_empty")

        val signingIn = clock.scope.launch { model.completeSignIn(other) }

        assertTrue(model.phase.value is Phase.SignedOut)
        assertNull(files.store().load())
        removing.complete(Unit)
        signingIn.join()
        assertFalse(sessionSavedDuringRemoval)
        assertEquals(1, removals)
        assertEquals("user_empty", files.store().load()?.userId)
    }

    @Test
    fun theOwnerOfTheRecordingsOnThisPhoneOutlivesTheProcess() = runBlocking {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)
        model(files.vault(), CapEnvironment.PRODUCTION)
        rejectedSessions.trySend(credentials)

        val recreated = model(files.vault())
        assertTrue((recreated.phase.value as Phase.SignedOut).notice.orEmpty().isNotEmpty())
        recreated.completeSignIn(session)

        assertEquals(0, removals)
        assertNull(SignInMemory(folder.root.resolve("sign-in.json")).remembered.owner)
    }

    @Test
    fun aCodeStepSurvivesTheProcessBeingRecreated() = runBlocking {
        val files = SessionFiles(folder.root)
        val environment = serve(::emailSignIn)
        val first = signIn(model(files.vault(), environment))
        first.showEmail()
        first.email.setTextAndPlaceCursorAtEnd("richie@cap.so")
        checkNotNull(first.sendCode()).join()
        wallClock += 2.minutes.inWholeMilliseconds

        val recreated = model(files.vault(), environment)
        val restored = signIn(recreated)
        assertEquals(SignInModel.Step.Code("richie@cap.so"), restored.step)
        restored.code.setTextAndPlaceCursorAtEnd("123456")
        checkNotNull(restored.verify()).join()

        assertEquals(Phase.SignedIn(credentials), recreated.phase.value)
        assertTrue(saved.keys().isEmpty())
    }

    private fun signedIn(handler: (RecordedRequest) -> Reply): Pair<AppModel, SessionFiles> {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)
        return model(files.vault(), serve(handler)) to files
    }

    @Test
    fun signingOutRevokesTheSessionAndForgetsIt() = runBlocking {
        val (model, files) = signedIn { json("""{"success":true}""") }

        checkNotNull(model.signOut()).join()
        removed.await()

        val request = checkNotNull(server).requests.single()
        assertEquals("POST", request.method)
        assertEquals("/api/mobile/session/revoke", request.path)
        assertEquals("Bearer ${session.apiKey}", request.headers["authorization"])
        assertNull((model.phase.value as Phase.SignedOut).notice)
        assertNull(files.store().load())
        assertFalse(model.isSigningOut)
        assertEquals(1, removals)
    }

    @Test
    fun signingOutDoesNotDependOnTheServer() = runBlocking {
        val (model, files) = signedIn { json("{}", status = 500) }

        checkNotNull(model.signOut()).join()

        assertTrue(model.phase.value is Phase.SignedOut)
        assertNull(files.store().load())
    }

    @Test
    fun signingOutOfASessionTheServerAlreadyRejectedShowsNoNotice() = runBlocking {
        val (model, files) = signedIn { json("{}", status = 401) }

        checkNotNull(model.signOut()).join()

        assertNull((model.phase.value as Phase.SignedOut).notice)
        assertNull(files.store().load())
    }

    @Test
    fun anExpiredSessionForgetsUnlockedCapsBeforeSigningInAgain() = runBlocking {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)
        val vault = files.vault()
        val environment = serve {
            json("""{"accessToken":"sealed-token","expiresAt":"2099-01-01T00:00:00Z"}""")
        }
        val api = api(vault, environment)
        val model = model(vault, api)
        val id = checkNotNull(CapId.parse("cap_a"))
        api.unlockCap(id, "password")
        assertTrue(api.hasVideoAccess(id))

        rejectedSessions.trySend(credentials)
        model.completeSignIn(session)

        assertFalse(api.hasVideoAccess(id))
    }

    @Test
    fun anExpiredSessionDuringSignOutCannotStartAnotherSignInUntilRevokeFinishes() = runBlocking {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val (model, _) =
            signedIn {
                arrived.complete(Unit)
                runBlocking { release.await() }
                json("{}", status = 401)
            }

        val signingOut = checkNotNull(model.signOut())
        try {
            arrived.await()
            rejectedSessions.send(credentials)
            assertTrue(model.phase.value is Phase.SignedIn)
        } finally {
            release.complete(Unit)
            signingOut.join()
        }

        removed.await()
        assertNull((model.phase.value as Phase.SignedOut).notice)
        assertEquals(1, removals)
    }

    @Test
    fun aRevokeTheServerNeverAnswersIsGivenFourSeconds() = runBlocking {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val (model, files) =
            signedIn {
                arrived.complete(Unit)
                runBlocking { release.await() }
                json("""{"success":true}""")
            }

        val signingOut = checkNotNull(model.signOut())
        arrived.await()
        assertTrue(model.isSigningOut)
        assertNull(model.signOut())
        clock.advance(3999.milliseconds)
        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(credentials, files.store().load())

        clock.advance(1.milliseconds)
        signingOut.join()
        release.complete(Unit)

        assertTrue(model.phase.value is Phase.SignedOut)
        assertNull(files.store().load())
        assertFalse(model.isSigningOut)
    }

    private fun recording(phase: RecordingJob.Phase, capId: String?) =
        RecordingJob(
            userId = session.userId,
            title = "Cap Recording",
            format = RecordingJob.Format(width = 1080, height = 1920, fps = 30),
            organizationId = null,
            folderId = null,
            hasAudio = false,
            capId = capId,
            phase = phase,
        )

    private val discarded = CompletableDeferred<Unit>()

    private fun signedInWithRecordings(
        handler: (RecordedRequest) -> Reply
    ): Triple<AppModel, RecordingUploads, ApiServer> {
        val started = ApiServer(handler)
        apiServer = started
        val files = SessionFiles(folder.root)
        files.store().save(credentials)
        val vault = files.vault()
        val api = api(vault, started.environment)
        val root = folder.newFolder("recordings")
        for (job in
            listOf(
                recording(RecordingJob.Phase.UPLOADING, "cap_uploading"),
                recording(RecordingJob.Phase.FAILED, "cap_failed"),
                recording(RecordingJob.Phase.COMPLETED, "cap_completed"),
                recording(RecordingJob.Phase.RECORDING, null),
            )) {
            val directory = File(root, job.id).apply { mkdirs() }
            File(directory, "job.json").writeText(CapJson.json.encodeToString(job))
        }
        val uploads =
            RecordingUploads(
                root,
                api,
                UploadEngine(started.environment),
                { session.userId },
                clock.scope,
            )
        val model =
            model(vault, api) {
                try {
                    uploads.discardUnfinished()
                } finally {
                    discarded.complete(Unit)
                }
            }
        return Triple(model, uploads, started)
    }

    private fun ApiServer.calls() = requests.map { "${it.method} ${it.path}" }

    @Test
    fun signingOutDeletesTheCapsOfUnfinishedRecordingsBeforeRevokingTheSession() = runBlocking {
        val (model, uploads, server) = signedInWithRecordings { json("""{"success":true}""") }

        checkNotNull(model.signOut()).join()

        assertEquals(
            setOf("DELETE /api/mobile/caps/cap_uploading", "DELETE /api/mobile/caps/cap_failed"),
            server.calls().dropLast(1).toSet(),
        )
        assertEquals(3, server.requests.size)
        assertEquals("POST /api/mobile/session/revoke", server.calls().last())
        assertEquals(listOf("cap_completed"), uploads.jobs.map { it.capId })
        assertTrue(model.phase.value is Phase.SignedOut)
    }

    @Test
    fun signingOutRevokesTheSessionWhenDeletingARecordingFails() = runBlocking {
        val (model, uploads, server) =
            signedInWithRecordings {
                if (it.method == "DELETE") json("{}", status = 500)
                else json("""{"success":true}""")
            }

        checkNotNull(model.signOut()).join()

        assertEquals("POST /api/mobile/session/revoke", server.calls().last())
        assertEquals(listOf("cap_completed"), uploads.jobs.map { it.capId })
        assertTrue(model.phase.value is Phase.SignedOut)
        assertFalse(model.isSigningOut)
    }

    @Test
    fun aRecordingDeleteTheServerNeverAnswersIsGivenTwoSeconds() = runBlocking {
        val held = HeldReply(json("""{"success":true}"""))
        val (model, _, server) =
            signedInWithRecordings {
                if (it.method == "DELETE") held.answer() else json("""{"success":true}""")
            }

        try {
            val signingOut = checkNotNull(model.signOut())
            held.arrived.await()
            clock.advance(1999.milliseconds)
            assertEquals(0, server.count("POST", "/api/mobile/session/revoke"))
            assertEquals(Phase.SignedIn(credentials), model.phase.value)
            assertFalse(discarded.isCompleted)

            clock.advance(1.milliseconds)
            assertTrue(discarded.isCompleted)
            signingOut.join()

            assertEquals("POST /api/mobile/session/revoke", server.calls().last())
            assertTrue(model.phase.value is Phase.SignedOut)
            assertFalse(model.isSigningOut)
        } finally {
            held.release.complete(Unit)
        }
    }

    @Test
    fun signingOutWhileSignedOutDoesNothing() {
        val model = model(SessionFiles(folder.root).vault(), serve { json("{}") })

        assertNull(model.signOut())

        assertTrue(checkNotNull(server).requests.isEmpty())
        assertEquals(0, removals)
    }
}
