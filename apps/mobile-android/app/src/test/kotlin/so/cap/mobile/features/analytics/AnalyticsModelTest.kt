package so.cap.mobile.features.analytics

import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.snapshots.Snapshot
import java.time.Duration
import java.time.Instant
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.rules.Timeout
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsRange
import so.cap.kit.AnalyticsSnapshot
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
import so.cap.mobile.features.analytics.AnalyticsModel.State

class AnalyticsModelTest {
    @get:Rule val limit: Timeout = Timeout.seconds(60)
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val cache by lazy { SnapshotCache(folder.root) }
    private var server: ApiServer? = null
    private var now = Instant.parse("2026-12-23T12:30:00Z")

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
        return AnalyticsModel(scope, api, cache, Samples.richie.userId, clock.scope) { now }
            .also {
                it.organizationChanged("org_cap")
            }
    }

    private fun data(views: Int) =
        """{"capName":null,"counts":{"caps":2,"views":$views,"comments":1,"reactions":0},""" +
            """"chart":[{"bucket":"2026-11-30T00:00:00.000Z","views":$views}],""" +
            """"breakdowns":{"countries":[{"name":"GB","views":$views,"percentage":100}]}}"""

    private fun available(views: Int) = json("""{"available":true,"data":${data(views)}}""")

    private fun saved(views: Int, fetchedAt: Instant = now.minus(Duration.ofHours(2))) =
        AnalyticsSnapshot(
            CapJson.json.decodeFromString(AnalyticsData.serializer(), data(views)),
            fetchedAt,
        )

    private suspend fun cached(range: String = "7d") =
        cache.read(
            AnalyticsSnapshot.serializer(),
            Samples.richie.userId,
            "analytics-org_cap-all-$range",
        )

    private suspend fun save(snapshot: AnalyticsSnapshot, range: String = "7d") =
        cache.write(
            AnalyticsSnapshot.serializer(),
            snapshot,
            Samples.richie.userId,
            "analytics-org_cap-all-$range",
        )

    private val requests
        get() = checkNotNull(server).requests.map { it.path }

    private val AnalyticsModel.views
        get() = (state as State.Loaded).snapshot.data.counts.views

    @Test
    fun cachedAnalyticsShowFirstAndTheServersReplaceThem() = runBlocking {
        save(saved(7))
        val held = HeldReply(available(42))
        val model = model { held.answer() }

        val load = checkNotNull(model.load())
        held.arrived.await()
        assertEquals(7, model.views)
        assertTrue(model.isRefreshing)

        held.release.complete(Unit)
        load.join()
        assertEquals(42, model.views)
        assertEquals(42, cached()?.data?.counts?.views)
        assertEquals(now, cached()?.fetchedAt)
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
        assertNull(cached())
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
        assertNull(cached())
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
        assertNull(model.problem)
    }

    @Test
    fun aFailureOverLoadedAnalyticsKeepsThemAndSaysSo() = runBlocking {
        var reply = available(42)
        val model = model { reply }
        model.load()?.join()

        reply = json("{}", status = 500)
        model.load(force = true)?.join()

        assertEquals(42, model.views)
        assertEquals(CapApiError.Server(500), model.problem)

        reply = available(43)
        model.load(force = true)?.join()

        assertEquals(43, model.views)
        assertNull(model.problem)
    }

    @Test
    fun loadedAnalyticsAreFetchedAgainOnlyWhenForced() = runBlocking {
        val model = model { available(42) }

        model.load()?.join()
        assertNull(model.load())
        model.load(force = true)?.join()

        assertEquals(2, requests.count { "range=7d" in it })

        now = now.plus(Duration.ofMinutes(5))
        model.load()?.join()
        assertEquals(3, requests.count { "range=7d" in it })
    }

    @Test
    fun eachRangeAndSpaceIsAskedForAndKeptApart() = runBlocking {
        val model = model { request ->
            available(if ("range=30d" in request.path) 30 else 7)
        }
        model.load()?.join()

        model.select(AnalyticsRange.MONTH)
        model.spaceId = "space_design"
        model.load()?.join()

        assertTrue("/api/mobile/analytics?range=7d" in requests)
        assertTrue("/api/mobile/analytics?range=30d&spaceId=space_design" in requests)
        assertEquals(30, model.views)
        model.select(AnalyticsRange.WEEK)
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

    private fun cap(id: String) = AnalyticsScope.Cap(checkNotNull(CapId.parse(id)), "Walkthrough")

    @Test
    fun aCapsLastNumbersAreThereWhenTheServerIsNot() = runBlocking {
        var reply = available(9)
        val online = model(cap("cap_a")) { reply }
        online.load()?.join()
        assertTrue("/api/mobile/caps/cap_a/analytics?range=7d" in requests)

        reply = json("{}", status = 503)
        now = now.plus(Duration.ofHours(3))
        val later = model(cap("cap_a")) { reply }
        later.load()?.join()

        assertEquals(9, later.shown?.snapshot?.data?.counts?.views)
        assertEquals(now.minus(Duration.ofHours(3)), later.shown?.snapshot?.fetchedAt)
        assertEquals(CapApiError.Server(503), later.problem)

        val other = model(cap("cap_b")) { reply }
        other.load()?.join()
        assertNull(other.shown)
    }

    @Test
    fun onlyTheCapsLookedAtLastAreKept() = runBlocking {
        val caps = List(AnalyticsModel.KEPT_CAPS + 1) { "cap_$it" }
        for (id in caps) {
            val model = model(cap(id)) { available(9) }
            model.load()?.join()
            server?.close()
        }

        fun files(id: String) = folder.root.walk().count { "-$id-" in it.name }
        assertEquals(0, files(caps.first()))
        assertTrue(files(caps[1]) > 0)
        assertTrue(files(caps.last()) > 0)
    }

    @Test
    fun theRangesNextToTheOneOnScreenAreFetchedAhead() = runBlocking {
        val held = mapOf("24h" to HeldReply(available(1)), "30d" to HeldReply(available(30)))
        val model = model { request ->
            held.entries.firstOrNull { "range=${it.key}" in request.path }?.value?.answer()
                ?: available(7)
        }

        val week = checkNotNull(model.load())
        held.getValue("30d").arrived.await()
        model.waitFor(AnalyticsRange.WEEK)
        week.outwait()
        held.getValue("24h").arrived.await()
        model.select(AnalyticsRange.MONTH)
        val month = checkNotNull(model.load())
        held.values.forEach { it.release.complete(Unit) }
        month.join()

        assertEquals(30, model.views)
        assertEquals(1, requests.count { "range=30d" in it })
    }

    private suspend fun AnalyticsModel.waitFor(range: AnalyticsRange) {
        val observer = Snapshot.registerGlobalWriteObserver { Snapshot.sendApplyNotifications() }
        try {
            snapshotFlow { loaded(range) }.first { it != null }
        } finally {
            observer.dispose()
        }
    }

    private suspend fun Job.outwait() {
        while (isActive) {
            clock.advance(AnalyticsModel.COMPARISON_PATIENCE)
            yield()
        }
    }

    @Test
    fun aRangeAppearsOnceWithWhatItIsComparedWith() = runBlocking {
        val lifetime = HeldReply(available(90))
        val model = model { request ->
            when {
                "range=lifetime" in request.path -> lifetime.answer()
                "range=30d" in request.path -> available(30)
                else -> available(7)
            }
        }
        model.load()?.join()
        assertEquals(30, model.shown?.wider?.data?.counts?.views)

        model.select(AnalyticsRange.MONTH)
        val load = checkNotNull(model.load())
        lifetime.arrived.await()
        assertEquals(AnalyticsRange.WEEK, model.shown?.range)

        lifetime.release.complete(Unit)
        load.join()
        assertEquals(AnalyticsRange.MONTH, model.shown?.range)
        assertEquals(90, model.shown?.wider?.data?.counts?.views)

        model.select(AnalyticsRange.WEEK)
        assertEquals(AnalyticsRange.WEEK, model.shown?.range)
        assertEquals(30, model.shown?.wider?.data?.counts?.views)
    }

    @Test
    fun aSlowComparisonIsLeftOutAndDoesNotTurnUpLater() = runBlocking {
        val lifetime = HeldReply(available(90))
        val model = model { request ->
            when {
                "range=lifetime" in request.path -> lifetime.answer()
                "range=30d" in request.path -> available(30)
                else -> available(7)
            }
        }
        model.load()?.join()

        model.select(AnalyticsRange.MONTH)
        val load = checkNotNull(model.load())
        lifetime.arrived.await()
        model.waitFor(AnalyticsRange.MONTH)
        load.outwait()
        val shown = checkNotNull(model.shown)
        assertEquals(AnalyticsRange.MONTH, shown.range)
        assertNull(shown.wider)

        lifetime.release.complete(Unit)
        model.waitFor(AnalyticsRange.LIFETIME)
        assertEquals(shown, model.shown)
    }

    @Test
    fun aRangeThatIsStillLoadingLeavesTheLastOneUp() = runBlocking {
        val held = HeldReply(available(30))
        val model = model { request ->
            if ("range=30d" in request.path) held.answer() else available(7)
        }
        val week = checkNotNull(model.load())
        model.waitFor(AnalyticsRange.WEEK)
        week.outwait()

        model.select(AnalyticsRange.MONTH)
        val load = checkNotNull(model.load())
        assertEquals(State.Loading, model.state)
        assertEquals(AnalyticsRange.WEEK, model.shown?.range)

        held.release.complete(Unit)
        load.join()
        assertEquals(AnalyticsRange.MONTH, model.shown?.range)
        assertEquals(30, model.shown?.snapshot?.data?.counts?.views)
    }

    @Test
    fun aFetchAheadThatFailsStaysQuietUntilItsRangeIsChosen() = runBlocking {
        val failing = HeldReply(json("{}", status = 500))
        val model = model { request ->
            if ("range=24h" in request.path) failing.answer() else available(7)
        }
        model.load()?.join()
        failing.arrived.await()

        model.select(AnalyticsRange.DAY)
        val load = checkNotNull(model.load())
        failing.release.complete(Unit)
        load.join()

        assertEquals(State.Failed(CapApiError.Server(500)), model.state)
        assertNull(model.shown)
    }

    @Test
    fun savedNumbersKeepTheirAgeWhenTheServerCannotBeReached() = runBlocking {
        val old = saved(7)
        save(old)
        val model = model { json("{}", status = 503) }

        model.load()?.join()

        assertEquals(old, model.shown?.snapshot)
        assertEquals(CapApiError.Server(503), model.problem)
    }

    @Test
    fun aSpaceDoesNotBorrowTheOrganizationsNumbers() = runBlocking {
        val model = model { available(7) }
        model.load()?.join()

        model.spaceId = "space_design"

        assertNull(model.shown)
    }
}
