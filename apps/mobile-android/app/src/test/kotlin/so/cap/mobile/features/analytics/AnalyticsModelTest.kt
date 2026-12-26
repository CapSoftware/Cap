package so.cap.mobile.features.analytics

import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsRange
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapId
import so.cap.kit.CapJson
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.HeldReply
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.features.analytics.AnalyticsModel.State

class AnalyticsModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val cache by lazy { SnapshotCache(folder.root) }
    private val toasts = ToastCenter(clock.scope)
    private var server: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun model(
        scope: AnalyticsScope = AnalyticsScope.Organization,
        handler: (RecordedRequest) -> Reply,
    ): AnalyticsModel {
        val started = ApiServer(handler)
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        return AnalyticsModel(scope, api, cache, Samples.richie.userId, toasts, clock.scope).also {
            it.organizationChanged("org_cap")
        }
    }

    private fun data(views: Int) =
        """{"capName":null,"counts":{"caps":2,"views":$views,"comments":1,"reactions":0},""" +
            """"chart":[{"bucket":"2026-11-30T00:00:00.000Z","views":$views}],""" +
            """"breakdowns":{"countries":[{"name":"GB","views":$views,"percentage":100}]}}"""

    private fun available(views: Int) = json("""{"available":true,"data":${data(views)}}""")

    private fun decoded(views: Int) =
        CapJson.json.decodeFromString(AnalyticsData.serializer(), data(views))

    private val requests
        get() = checkNotNull(server).requests.map { it.path }

    private val AnalyticsModel.views
        get() = (state as State.Loaded).data.counts.views

    @Test
    fun cachedAnalyticsShowFirstAndTheServersReplaceThem() = runBlocking {
        cache.write(
            AnalyticsData.serializer(),
            decoded(7),
            Samples.richie.userId,
            "analytics-org_cap-all-7d",
        )
        val held = HeldReply(available(42))
        val model = model { held.answer() }

        val load = checkNotNull(model.load())
        held.arrived.await()
        assertEquals(7, model.views)
        assertTrue(model.isRefreshing)

        held.release.complete(Unit)
        load.join()
        assertEquals(42, model.views)
        val saved =
            cache.read(
                AnalyticsData.serializer(),
                Samples.richie.userId,
                "analytics-org_cap-all-7d",
            )
        assertEquals(42, saved?.counts?.views)
    }

    @Test
    fun aReplyThatArrivesAfterAnOrganizationSwitchIsDropped() = runBlocking {
        val held = HeldReply(available(42))
        val model = model { held.answer() }

        val load = checkNotNull(model.load())
        held.arrived.await()
        model.organizationChanged("org_other")
        held.release.complete(Unit)
        load.join()

        model.organizationChanged("org_cap")
        assertEquals(State.Loading, model.state)
        assertNull(
            cache.read(
                AnalyticsData.serializer(),
                Samples.richie.userId,
                "analytics-org_cap-all-7d",
            )
        )
    }

    @Test
    fun switchingOrganizationCancelsTheLoadForTheOneLeft() = runBlocking {
        val held = HeldReply(available(42))
        val model = model { held.answer() }

        val load = checkNotNull(model.load())
        held.arrived.await()
        model.organizationChanged("org_other")
        load.join()
        held.release.complete(Unit)

        assertTrue(load.isCancelled)
        model.organizationChanged("org_cap")
        assertEquals(State.Loading, model.state)
        assertNull(
            cache.read(
                AnalyticsData.serializer(),
                Samples.richie.userId,
                "analytics-org_cap-all-7d",
            )
        )
    }

    @Test
    fun analyticsThatAreNotAvailableNeedCapPro() = runBlocking {
        val model = model { json("""{"available":false,"data":null}""") }

        model.load()?.join()

        assertEquals(State.ProRequired, model.state)
    }

    @Test
    fun aFailureWithNothingToShowIsShownInPlace() = runBlocking {
        val model = model { json("{}", status = 500) }

        model.load()?.join()

        assertEquals(State.Failed(CapApiError.Server(500)), model.state)
        assertNull(toasts.current.value)
    }

    @Test
    fun aFailureOverLoadedAnalyticsKeepsThemAndShowsAToast() = runBlocking {
        var reply = available(42)
        val model = model { reply }
        model.load()?.join()

        reply = json("{}", status = 500)
        model.load(force = true)?.join()

        assertEquals(42, model.views)
        assertEquals(CapApiError.Server(500).description, toasts.current.value?.message)
    }

    @Test
    fun loadedAnalyticsAreFetchedAgainOnlyWhenForced() = runBlocking {
        val model = model { available(42) }

        model.load()?.join()
        assertNull(model.load())
        model.load(force = true)?.join()

        assertEquals(2, requests.size)
    }

    @Test
    fun eachRangeAndSpaceIsAskedForAndKeptApart() = runBlocking {
        val model = model { request ->
            available(if ("range=30d" in request.path) 30 else 7)
        }
        model.load()?.join()

        model.range = AnalyticsRange.MONTH
        model.spaceId = "space_design"
        model.load()?.join()

        assertEquals(
            listOf(
                "/api/mobile/analytics?range=7d",
                "/api/mobile/analytics?range=30d&spaceId=space_design",
            ),
            requests,
        )
        assertEquals(30, model.views)
        model.range = AnalyticsRange.WEEK
        model.spaceId = null
        assertEquals(7, model.views)
    }

    @Test
    fun nothingLoadsBeforeTheOrganizationIsKnown() = runBlocking {
        val model = model { available(42) }
        model.organizationChanged(null)

        assertNull(model.load())
        assertEquals(State.Loading, model.state)
    }

    @Test
    fun switchingOrganizationClearsTheSpaceFilter() = runBlocking {
        val model = model { available(42) }
        model.spaceId = "space_design"

        model.organizationChanged("org_cap")
        assertEquals("space_design", model.spaceId)
        model.organizationChanged("org_acme")

        assertNull(model.spaceId)
        assertEquals("org_acme", model.organizationId)
    }

    @Test
    fun aSwitchThatDoesNotHappenKeepsTheSpaceFilter() = runBlocking {
        val model = model { available(42) }
        model.spaceId = "space_design"

        model.organizationChanged(null)
        model.organizationChanged("org_cap")

        assertEquals("space_design", model.spaceId)
    }

    @Test
    fun aCapsAnalyticsAreAskedForByIdAndNeverCached() = runBlocking {
        val id = checkNotNull(CapId.parse("cap_a"))
        val model = model(AnalyticsScope.Cap(id, "Walkthrough")) { available(9) }

        model.load()?.join()

        assertEquals(listOf("/api/mobile/caps/cap_a/analytics?range=7d"), requests)
        assertEquals(9, model.views)
        assertTrue(folder.root.walk().none { it.isFile })
    }
}
