package so.cap.mobile.app

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.Bootstrap
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapJson
import so.cap.kit.CredentialSnapshot
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.features.auth.SignInModel

class SessionModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val cache by lazy { SnapshotCache(folder.root) }
    private var server: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun serve(handler: (RecordedRequest) -> Reply): CapApi {
        val started = ApiServer(handler)
        server = started
        return CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
    }

    private fun model(
        scope: CoroutineScope = clock.scope,
        handler: (RecordedRequest) -> Reply,
    ) = SessionModel(serve(handler), cache, Samples.richie, scope)

    private fun answers(bootstrap: Reply, plan: Reply = json(Samples.plan(upgraded = true))) =
        { request: RecordedRequest ->
            if (request.path == "/api/desktop/plan") plan else bootstrap
        }

    private fun decoded(bootstrap: String): Bootstrap =
        CapJson.json.decodeFromString(Bootstrap.serializer(), bootstrap)

    private suspend fun remember(bootstrap: String, userId: String = Samples.richie.userId) =
        cache.write(Bootstrap.serializer(), decoded(bootstrap), userId, "bootstrap")

    private fun bootstrapRequests() = checkNotNull(server).count("GET", "/api/mobile/bootstrap")

    @Test
    fun startLoadsTheBootstrapAndThePlan() = runBlocking {
        val model = model(handler = answers(json(Samples.bootstrap())))

        checkNotNull(model.start()).join()

        assertEquals(decoded(Samples.bootstrap()), model.bootstrap)
        assertNull(model.bootstrapError)
        assertEquals("org_cap", model.organizationId)
        assertTrue(model.isPro)
        val requests = checkNotNull(server).requests
        assertEquals(
            setOf("/api/mobile/bootstrap", "/api/desktop/plan"),
            requests.map { it.path }.toSet(),
        )
        assertTrue(requests.all { it.method == "GET" })
        assertTrue(
            requests.all { it.headers["authorization"] == "Bearer ${Samples.richie.apiKey}" }
        )
    }

    @Test
    fun theCachedBootstrapIsShownBeforeTheServerAnswers() = runBlocking {
        remember(Samples.bootstrap(userName = "Cached"))
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val model =
            model(
                handler =
                    answers(json(Samples.bootstrap(userName = "Fresh"))).let { answer ->
                        { request ->
                            if (request.path == "/api/mobile/bootstrap") {
                                arrived.complete(Unit)
                                runBlocking { release.await() }
                            }
                            answer(request)
                        }
                    }
            )

        val start = checkNotNull(model.start())
        arrived.await()
        assertEquals("Cached", model.bootstrap?.user?.name)

        release.complete(Unit)
        start.join()
        assertEquals("Fresh", model.bootstrap?.user?.name)
    }

    @Test
    fun thePlanIsRequestedWhileTheBootstrapIsStillLoading() = runBlocking {
        val planArrived = CompletableDeferred<Unit>()
        val model =
            model(
                handler = { request ->
                    if (request.path == "/api/desktop/plan") {
                        planArrived.complete(Unit)
                        json(Samples.plan(upgraded = true))
                    } else {
                        runBlocking { planArrived.await() }
                        json(Samples.bootstrap())
                    }
                }
            )

        checkNotNull(model.start()).join()

        assertNotNull(model.bootstrap)
        assertTrue(model.isPro)
    }

    @Test
    fun aFreshBootstrapIsSavedForTheNextLaunch() = runBlocking {
        val model = model(handler = answers(json(Samples.bootstrap(userName = "Fresh"))))

        checkNotNull(model.start()).join()

        val saved = cache.read(Bootstrap.serializer(), Samples.richie.userId, "bootstrap")
        assertEquals("Fresh", saved?.user?.name)
    }

    @Test
    fun anotherUsersCachedBootstrapIsNotShown() = runBlocking {
        remember(Samples.bootstrap(userName = "Someone else"), userId = "user_sam")
        val model = model(handler = answers(json("{}", status = 500)))

        checkNotNull(model.start()).join()

        assertNull(model.bootstrap)
    }

    @Test
    fun aFailedRefreshKeepsTheBootstrapAndRecordsTheError() = runBlocking {
        remember(Samples.bootstrap(userName = "Cached"))
        var status = 500
        val model =
            model(
                handler = { request ->
                    answers(json(Samples.bootstrap(userName = "Fresh"), status))(request)
                }
            )

        checkNotNull(model.start()).join()
        assertEquals("Cached", model.bootstrap?.user?.name)
        assertEquals(CapApiError.Server(500), model.bootstrapError)

        status = 200
        model.refreshBootstrap().join()
        assertEquals("Fresh", model.bootstrap?.user?.name)
        assertNull(model.bootstrapError)
    }

    @Test
    fun aRefreshWhileOneIsInFlightSendsNoSecondRequest() = runBlocking {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val model =
            model(
                handler = {
                    arrived.complete(Unit)
                    runBlocking { release.await() }
                    json(Samples.bootstrap())
                }
            )

        val first = model.refreshBootstrap()
        arrived.await()
        val second = model.refreshBootstrap()
        release.complete(Unit)
        first.join()
        second.join()

        assertEquals(1, bootstrapRequests())

        model.refreshBootstrap().join()
        assertEquals(2, bootstrapRequests())
    }

    @Test
    fun startRunsOnce() = runBlocking {
        val model = model(handler = answers(json(Samples.bootstrap())))

        checkNotNull(model.start()).join()
        assertNull(model.start())

        assertEquals(1, bootstrapRequests())
    }

    @Test
    fun theOrganizationFallsBackToTheUsersWhenTheBootstrapNamesNone() = runBlocking {
        val model = model(handler = answers(json(Samples.bootstrap(activeOrganizationId = null))))
        assertNull(model.organizationId)

        checkNotNull(model.start()).join()

        assertEquals("org_cap", model.organizationId)
    }

    @Test
    fun aPlanThatCannotBeLoadedIsNotPro() = runBlocking {
        val model =
            model(handler = answers(json(Samples.bootstrap()), plan = json("{}", status = 500)))

        checkNotNull(model.start()).join()

        assertNull(model.plan)
        assertFalse(model.isPro)
    }

    @Test
    fun aFreePlanIsNotPro() = runBlocking {
        val model =
            model(
                handler =
                    answers(json(Samples.bootstrap()), plan = json(Samples.plan(upgraded = false)))
            )

        checkNotNull(model.start()).join()

        assertEquals(false, model.plan?.upgraded)
        assertFalse(model.isPro)
    }

    @Test
    fun aReplyThatArrivesAfterTheSessionEndedChangesNothing() = runBlocking {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val model =
            model(
                handler = {
                    arrived.complete(Unit)
                    runBlocking { release.await() }
                    json(Samples.bootstrap())
                }
            )

        val refresh = model.refreshBootstrap()
        arrived.await()
        clock.scope.cancel()
        release.complete(Unit)
        refresh.join()

        assertNull(model.bootstrap)
        assertNull(model.bootstrapError)
        assertNull(cache.read(Bootstrap.serializer(), Samples.richie.userId, "bootstrap"))
    }

    @Test
    fun thereIsNoLibraryUntilTheOrganisationIsKnown() = runBlocking {
        val model = model(handler = answers(json(Samples.bootstrap())))
        assertNull(model.currentLibraryKey)

        checkNotNull(model.start()).join()

        assertEquals(
            LibraryKey("org_cap", LibraryScope.Personal, folderId = null),
            model.currentLibraryKey,
        )
    }

    @Test
    fun aLibraryIsKeptPerKey() = runBlocking {
        val model = model(handler = answers(json(Samples.bootstrap())))
        checkNotNull(model.start()).join()
        val key = checkNotNull(model.currentLibraryKey)

        assertSame(model.library(key), model.library(key))
        assertNotSame(model.library(key), model.library(key.copy(folderId = "folder_launch")))
        assertEquals(key, model.library(key).key)
    }

    @Test
    fun aBootstrapForTheSameOrganisationKeepsTheLibraries() = runBlocking {
        val model = model(handler = answers(json(Samples.bootstrap())))
        checkNotNull(model.start()).join()
        val key = checkNotNull(model.currentLibraryKey)
        val library = model.library(key)

        model.refreshBootstrap().join()

        assertSame(library, model.library(key))
    }

    @Test
    fun aBootstrapForAnotherOrganisationDropsAndStopsTheLibraries() = runBlocking {
        var organization = "org_cap"
        val listArrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val model =
            model(
                handler = { request ->
                    when (request.path.substringBefore('?')) {
                        "/api/mobile/caps" -> {
                            listArrived.complete(Unit)
                            runBlocking { release.await() }
                            json(Samples.page(listOf(Samples.cap("a"))))
                        }
                        "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
                        else -> json(Samples.bootstrap(activeOrganizationId = organization))
                    }
                }
            )
        checkNotNull(model.start()).join()
        val key = checkNotNull(model.currentLibraryKey)
        val library = model.library(key)
        val load = library.loadIfNeeded()
        listArrived.await()

        organization = "org_acme"
        model.refreshBootstrap().join()
        release.complete(Unit)
        load.join()

        assertEquals("org_acme", model.currentLibraryKey?.organizationId)
        assertNotSame(library, model.library(key))
        assertTrue(library.caps.isEmpty())
    }

    private fun holder(phase: MutableStateFlow<Phase>, scopes: MutableList<CoroutineScope>) =
        SessionHolder(phase, clock.scope) { credentials, scope ->
            scopes += scope
            SessionModel(
                serve(answers(json(Samples.bootstrap()))),
                cache,
                credentials,
                scope,
            )
        }

    private fun signedOut() =
        Phase.SignedOut(
            SignInModel(serve { json("{}") }, clock.scope, onSession = {}),
            notice = null,
        )

    @Test
    fun thereIsNoSessionWhileSignedOut() {
        val holder = holder(MutableStateFlow(signedOut()), mutableListOf())

        assertNull(holder.session)
    }

    @Test
    fun signingInStartsASessionForThoseCredentials() {
        val phase = MutableStateFlow<Phase>(signedOut())
        val holder = holder(phase, mutableListOf())

        phase.value = Phase.SignedIn(Samples.richie)

        assertEquals(Samples.richie, holder.session?.credentials)
        assertNull(holder.session?.start())
    }

    @Test
    fun aSavedSessionIsStartedStraightAway() {
        val holder = holder(MutableStateFlow(Phase.SignedIn(Samples.richie)), mutableListOf())

        assertEquals(Samples.richie, holder.session?.credentials)
    }

    @Test
    fun signingOutEndsTheSessionAndItsWork() {
        val phase = MutableStateFlow<Phase>(Phase.SignedIn(Samples.richie))
        val scopes = mutableListOf<CoroutineScope>()
        val holder = holder(phase, scopes)

        phase.value = signedOut()

        assertNull(holder.session)
        assertFalse(scopes.single().isActive)
        assertTrue(clock.scope.isActive)
    }

    @Test
    fun theSessionEndsWithItsHolder() {
        val scopes = mutableListOf<CoroutineScope>()
        holder(MutableStateFlow(Phase.SignedIn(Samples.richie)), scopes)

        clock.scope.cancel()

        assertFalse(scopes.single().isActive)
    }

    @Test
    fun signingInAsSomeoneElseReplacesTheSession() {
        val phase = MutableStateFlow<Phase>(Phase.SignedIn(Samples.richie))
        val scopes = mutableListOf<CoroutineScope>()
        val holder = holder(phase, scopes)
        val first = holder.session
        val other = CredentialSnapshot("1f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_empty")

        phase.value = Phase.SignedIn(other)

        assertNotSame(first, holder.session)
        assertEquals(other, holder.session?.credentials)
        assertFalse(scopes[0].isActive)
        assertTrue(scopes[1].isActive)
    }

    @Test
    fun theSameCredentialsKeepTheSession() {
        val phase = MutableStateFlow<Phase>(Phase.SignedIn(Samples.richie))
        val holder = holder(phase, mutableListOf())
        val first = holder.session

        phase.value = Phase.SignedIn(Samples.richie.copy())

        assertSame(first, holder.session)
    }
}
