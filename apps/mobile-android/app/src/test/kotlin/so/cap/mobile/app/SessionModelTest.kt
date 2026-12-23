package so.cap.mobile.app

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.builtins.serializer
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
import so.cap.kit.AnalyticsData
import so.cap.kit.Bootstrap
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapJson
import so.cap.kit.CapsPage
import so.cap.kit.CredentialSnapshot
import so.cap.kit.MemberRole
import so.cap.kit.Organization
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
    fun endingTheSessionRunsWhatWaitsForTheEnd() {
        val model = model(handler = answers(json(Samples.bootstrap())))
        var ended = 0
        model.onEnd { ended += 1 }
        assertEquals(0, ended)

        clock.scope.cancel()

        assertEquals(1, ended)
    }

    @Test
    fun whatWaitsForASessionThatHasEndedRunsAtOnce() {
        val model = model(handler = answers(json(Samples.bootstrap())))
        clock.scope.cancel()
        var ended = 0

        model.onEnd { ended += 1 }

        assertEquals(1, ended)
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

    private val design = LibraryScope.Space("space_design")
    private val acme =
        Organization("org_acme", "Acme Studio", iconUrl = null, role = MemberRole.MEMBER)
    private val switchPath = "/api/mobile/user/active-organization"

    private fun organisations(
        requests: (RecordedRequest) -> Reply? = { null }
    ): (RecordedRequest) -> Reply {
        var active = "org_cap"
        return { request ->
            requests(request)
                ?: when (request.path.substringBefore('?')) {
                    switchPath -> {
                        active = request.body.substringAfter(""":"""").substringBefore('"')
                        json(bootstrapOf(active))
                    }
                    "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
                    "/api/mobile/caps" -> json(Samples.page(listOf(Samples.cap("a"))))
                    else -> json(bootstrapOf(active))
                }
        }
    }

    private fun bootstrapOf(organization: String) =
        Samples.bootstrap(
            activeOrganizationId = organization,
            spaces =
                if (organization == "org_cap") {
                    listOf("space_design" to "Design")
                } else {
                    listOf("space_sales" to "Sales")
                },
        )

    private suspend fun rememberedScope(organization: String) =
        cache.read(String.serializer(), Samples.richie.userId, "scope-$organization")

    @Test
    fun theLibraryStartsOnTheUsersOwnCaps() = runBlocking {
        val model = model(handler = organisations())

        checkNotNull(model.start()).join()

        assertEquals(LibraryScope.Personal, model.libraryScope)
        assertNull(model.selectedSpace)
        assertEquals(
            LibraryKey("org_cap", LibraryScope.Personal, folderId = null),
            model.currentLibraryKey,
        )
    }

    @Test
    fun theScopeBarIsShownForSpacesOrSeveralOrganisations() {
        fun shows(organizations: Int, spaces: Int): Boolean = runBlocking {
            val bootstrap =
                Samples.bootstrap(
                    organizations =
                        listOf("org_cap" to "Cap", "org_acme" to "Acme Studio").take(organizations),
                    spaces = listOf("space_design" to "Design").take(spaces),
                )
            server?.close()
            val model = model(handler = answers(json(bootstrap)))
            assertEquals(false, model.showsScopeBar)
            checkNotNull(model.start()).join()
            model.showsScopeBar
        }

        assertEquals(false, shows(organizations = 1, spaces = 0))
        assertTrue(shows(organizations = 1, spaces = 1))
        assertTrue(shows(organizations = 2, spaces = 0))
    }

    @Test
    fun selectingASpaceShowsItsLibraryAndIsRememberedForTheNextLaunch() = runBlocking {
        val model = model(handler = organisations())
        checkNotNull(model.start()).join()

        checkNotNull(model.select(design)).join()

        assertEquals(design, model.libraryScope)
        assertEquals("Design", model.selectedSpace?.name)
        assertEquals(LibraryKey("org_cap", design, folderId = null), model.currentLibraryKey)
        assertEquals("space_design", rememberedScope("org_cap"))

        val api =
            CapApi(
                checkNotNull(server).environment,
                "Cap-Android/test",
                credentials = { Samples.richie },
            )
        val relaunched = SessionModel(api, cache, Samples.richie, clock.scope)
        checkNotNull(relaunched.start()).join()
        assertEquals(design, relaunched.libraryScope)
    }

    @Test
    fun theRememberedSpaceIsShownWithTheCachedBootstrap() = runBlocking {
        remember(bootstrapOf("org_cap"))
        cache.write(String.serializer(), "space_design", Samples.richie.userId, "scope-org_cap")
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val model =
            model(
                handler =
                    organisations { request ->
                        if (request.path == "/api/mobile/bootstrap") {
                            arrived.complete(Unit)
                            runBlocking { release.await() }
                        }
                        null
                    }
            )

        val start = checkNotNull(model.start())
        arrived.await()
        assertEquals(design, model.libraryScope)

        release.complete(Unit)
        start.join()
    }

    @Test
    fun selectingTheUsersOwnCapsForgetsTheSpace() = runBlocking {
        val model = model(handler = organisations())
        checkNotNull(model.start()).join()
        checkNotNull(model.select(design)).join()

        checkNotNull(model.select(LibraryScope.Personal)).join()

        assertEquals(LibraryScope.Personal, model.libraryScope)
        assertNull(rememberedScope("org_cap"))
    }

    @Test
    fun aRememberedSpaceThatIsGoneFallsBackToTheUsersOwnCaps() = runBlocking {
        cache.write(String.serializer(), "space_gone", Samples.richie.userId, "scope-org_cap")
        val model = model(handler = organisations())

        checkNotNull(model.start()).join()

        assertEquals(LibraryScope.Personal, model.libraryScope)
    }

    @Test
    fun aSelectedSpaceThatLeavesTheBootstrapFallsBackToTheUsersOwnCaps() = runBlocking {
        var spaces = listOf("space_design" to "Design")
        val model =
            model(
                handler =
                    organisations { request ->
                        if (request.path == "/api/mobile/bootstrap") {
                            json(Samples.bootstrap(spaces = spaces))
                        } else {
                            null
                        }
                    }
            )
        checkNotNull(model.start()).join()
        checkNotNull(model.select(design)).join()

        spaces = emptyList()
        model.refreshBootstrap().join()

        assertEquals(LibraryScope.Personal, model.libraryScope)
    }

    @Test
    fun theRememberedSpaceIsReadOncePerOrganisation() = runBlocking {
        val model = model(handler = organisations())
        checkNotNull(model.start()).join()
        cache.write(String.serializer(), "space_design", Samples.richie.userId, "scope-org_cap")

        model.refreshBootstrap().join()

        assertEquals(LibraryScope.Personal, model.libraryScope)
    }

    @Test
    fun switchingOrganisationReplacesTheBootstrapAndDropsTheLibraries() = runBlocking {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val model =
            model(
                handler =
                    organisations { request ->
                        if (request.path == switchPath) {
                            arrived.complete(Unit)
                            runBlocking { release.await() }
                        }
                        null
                    }
            )
        checkNotNull(model.start()).join()
        checkNotNull(model.select(design)).join()
        val key = checkNotNull(model.currentLibraryKey)
        val library = model.library(key)
        library.loadIfNeeded().join()

        val switch = checkNotNull(model.switchOrganization(acme))
        arrived.await()
        assertTrue(model.isSwitchingOrganization)
        assertNull(model.switchOrganization(acme))
        assertEquals("org_cap", model.organizationId)

        release.complete(Unit)
        switch.join()

        val request = checkNotNull(server).requests.single { it.path == switchPath }
        assertEquals("PATCH", request.method)
        assertEquals("""{"organizationId":"org_acme"}""", request.body)
        assertEquals(false, model.isSwitchingOrganization)
        assertEquals("org_acme", model.organizationId)
        assertEquals(LibraryScope.Personal, model.libraryScope)
        assertEquals(listOf("space_sales"), model.spaces.map { it.id })
        assertNotSame(library, model.library(key))
        assertEquals(false, library.refresh().isActive)
        assertEquals("Switched to Acme Studio", model.toasts.current.value?.message)
        assertEquals(
            "org_acme",
            cache
                .read(Bootstrap.serializer(), Samples.richie.userId, "bootstrap")
                ?.activeOrganizationId,
        )
    }

    @Test
    fun aLibraryListsNothingWhileTheOrganisationIsChanging() = runBlocking {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        var serverSwitched = false
        val model =
            model(
                handler =
                    organisations { request ->
                        when {
                            request.path == switchPath -> {
                                serverSwitched = true
                                arrived.complete(Unit)
                                runBlocking { release.await() }
                                null
                            }
                            request.path.startsWith("/api/mobile/caps") ->
                                json(
                                    Samples.page(
                                        if (serverSwitched) listOf(Samples.cap("acme"))
                                        else emptyList()
                                    )
                                )
                            else -> null
                        }
                    }
            )
        checkNotNull(model.start()).join()
        val key = checkNotNull(model.currentLibraryKey)
        val library = model.library(key)
        library.loadIfNeeded().join()
        assertEquals(LibraryModel.Status.Loaded, library.status)

        val switch = checkNotNull(model.switchOrganization(acme))
        arrived.await()
        val refresh = library.refresh()
        assertEquals(LibraryModel.Status.Loaded, library.status)
        release.complete(Unit)
        switch.join()
        refresh.join()

        assertTrue(library.caps.isEmpty())
        assertEquals(
            emptyList<String>(),
            cache.read(CapsPage.serializer(), Samples.richie.userId, key.cacheKey)?.caps?.map {
                it.id
            },
        )
    }

    @Test
    fun theScopeIsRememberedPerOrganisation() = runBlocking {
        val cap = Organization("org_cap", "Cap", iconUrl = null, role = MemberRole.OWNER)
        val model = model(handler = organisations())
        checkNotNull(model.start()).join()
        checkNotNull(model.select(design)).join()
        checkNotNull(model.switchOrganization(acme)).join()
        checkNotNull(model.select(LibraryScope.Space("space_sales"))).join()

        checkNotNull(model.switchOrganization(cap)).join()
        assertEquals(design, model.libraryScope)

        checkNotNull(model.switchOrganization(acme)).join()
        assertEquals(LibraryScope.Space("space_sales"), model.libraryScope)
    }

    @Test
    fun analyticsStillLoadingWhenTheOrganisationSwitchesAreNotSavedUnderTheOneLeft() = runBlocking {
        val analyticsArrived = CompletableDeferred<Unit>()
        val releaseAnalytics = CompletableDeferred<Unit>()
        val switchArrived = CompletableDeferred<Unit>()
        val releaseSwitch = CompletableDeferred<Unit>()
        val model =
            model(
                handler =
                    organisations { request ->
                        when (request.path.substringBefore('?')) {
                            "/api/mobile/analytics" -> {
                                analyticsArrived.complete(Unit)
                                runBlocking { releaseAnalytics.await() }
                                json(
                                    """{"available":true,"data":{"capName":null,""" +
                                        """"counts":{"caps":1,"views":9,"comments":0,""" +
                                        """"reactions":0},"chart":[],"breakdowns":{}}}"""
                                )
                            }
                            switchPath -> {
                                switchArrived.complete(Unit)
                                runBlocking { releaseSwitch.await() }
                                null
                            }
                            else -> null
                        }
                    }
            )
        checkNotNull(model.start()).join()
        val analytics = model.analytics
        assertEquals("org_cap", analytics.organizationId)
        val load = checkNotNull(analytics.load())
        analyticsArrived.await()

        val switch = checkNotNull(model.switchOrganization(acme))
        switchArrived.await()
        assertNull(analytics.organizationId)
        assertNull(analytics.load())
        releaseAnalytics.complete(Unit)
        load.join()
        releaseSwitch.complete(Unit)
        switch.join()

        assertEquals("org_acme", analytics.organizationId)
        assertNull(
            cache.read(
                AnalyticsData.serializer(),
                Samples.richie.userId,
                "analytics-org_cap-all-7d",
            )
        )
    }

    @Test
    fun switchingToTheCurrentOrganisationDoesNothing() = runBlocking {
        val model = model(handler = organisations())
        checkNotNull(model.start()).join()

        assertNull(model.switchOrganization(acme.copy(id = "org_cap")))

        assertEquals(0, checkNotNull(server).count("PATCH", switchPath))
    }

    @Test
    fun aSwitchThatFailsKeepsTheOrganisationAndSaysWhy() = runBlocking {
        val model =
            model(
                handler =
                    organisations { request ->
                        if (request.path == switchPath) json("{}", status = 500) else null
                    }
            )
        checkNotNull(model.start()).join()
        checkNotNull(model.select(design)).join()
        val key = checkNotNull(model.currentLibraryKey)
        val library = model.library(key)

        checkNotNull(model.switchOrganization(acme)).join()

        assertEquals("org_cap", model.organizationId)
        assertEquals(design, model.libraryScope)
        assertSame(library, model.library(key))
        assertEquals(false, model.isSwitchingOrganization)
        assertEquals(CapApiError.Server(500).description, model.toasts.current.value?.message)
        assertNull(model.bootstrapError)
    }

    private suspend fun switchedWhileRefreshing(late: Reply): SessionModel {
        var hold = false
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val model =
            model(
                handler =
                    organisations { request ->
                        if (hold && request.path == "/api/mobile/bootstrap") {
                            arrived.complete(Unit)
                            runBlocking { release.await() }
                            late
                        } else {
                            null
                        }
                    }
            )
        checkNotNull(model.start()).join()
        hold = true
        val refresh = model.refreshBootstrap()
        arrived.await()
        checkNotNull(model.switchOrganization(acme)).join()
        release.complete(Unit)
        refresh.join()
        return model
    }

    @Test
    fun aBootstrapRequestedBeforeASwitchIsDiscarded() = runBlocking {
        val model = switchedWhileRefreshing(late = json(bootstrapOf("org_cap")))

        assertEquals("org_acme", model.organizationId)
        assertEquals(listOf("space_sales"), model.spaces.map { it.id })
    }

    @Test
    fun aBootstrapFailureFromBeforeASwitchIsNotRecorded() = runBlocking {
        val model = switchedWhileRefreshing(late = json("{}", status = 500))

        assertNull(model.bootstrapError)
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
            SignInModel(
                serve { json("{}") },
                clock.scope,
                SignInMemory(folder.root.resolve("sign-in.json")),
                onSession = {},
            ),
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
    fun aFailedPlanIsKeptUntilARetrySucceeds() = runBlocking {
        var refusesPlan = true
        val model = model { request ->
            if (request.path == "/api/desktop/plan" && refusesPlan) Reply(500)
            else answers(json(Samples.bootstrap()), json(Samples.plan(upgraded = false)))(request)
        }

        model.refreshPlan().join()
        assertNull(model.plan)
        assertEquals(CapApiError.Server(500), model.planError)

        refusesPlan = false
        model.refreshPlan().join()
        assertEquals(false, model.plan?.upgraded)
        assertNull(model.planError)
    }

    @Test
    fun anEditedUserReplacesTheSignedInUser() = runBlocking {
        val model = model(handler = answers(json(Samples.bootstrap())))
        checkNotNull(model.start()).join()
        val edited = checkNotNull(model.bootstrap).user.copy(name = "Rich", lastName = null)

        model.updateUser(edited)

        assertEquals(edited, model.bootstrap?.user)
        assertEquals("Rich", model.bootstrap?.user?.displayName)
        assertEquals("org_cap", model.organizationId)
    }

    @Test
    fun aBootstrapAskedForBeforeAnEditDoesNotBringTheOldUserBack() = runBlocking {
        val held = HeldReply(json(Samples.bootstrap()))
        val model = model { request ->
            when {
                request.path == "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
                bootstrapRequests() == 2 -> held.answer()
                else -> json(Samples.bootstrap())
            }
        }
        checkNotNull(model.start()).join()
        val edited = checkNotNull(model.bootstrap).user.copy(name = "Rich", lastName = null)

        val refresh = model.refreshBootstrap()
        held.arrived.await()
        model.updateUser(edited)
        held.release.complete(Unit)
        refresh.join()
        assertEquals(edited, model.bootstrap?.user)

        model.refreshBootstrap().join()
        assertEquals(3, bootstrapRequests())
        assertEquals("Richie", model.bootstrap?.user?.name)
    }

    @Test
    fun aBootstrapAskedForBeforeAnOrganizationChangeIsReplacedByAFreshOne() = runBlocking {
        val held = HeldReply(json(Samples.bootstrap(userName = "Stale")))
        val model = model { request ->
            when {
                request.path == "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
                bootstrapRequests() == 2 -> held.answer()
                else -> json(Samples.bootstrap())
            }
        }
        checkNotNull(model.start()).join()

        val stale = model.refreshBootstrap()
        held.arrived.await()
        val fresh = model.reloadBootstrap()
        held.release.complete(Unit)
        fresh.join()
        stale.join()

        assertEquals(3, bootstrapRequests())
        assertEquals("Richie", model.bootstrap?.user?.name)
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
