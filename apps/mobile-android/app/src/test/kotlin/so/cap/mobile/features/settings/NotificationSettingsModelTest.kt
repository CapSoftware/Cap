package so.cap.mobile.features.settings

import java.util.concurrent.ConcurrentLinkedQueue
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.NotificationPreferences
import so.cap.kit.NotificationPreferences.Kind
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples

class NotificationSettingsModelTest {
    private class Gate {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
    }

    private val clock = ModelClock()
    private val state =
        mutableMapOf(
            "comments" to true,
            "replies" to true,
            "views" to true,
            "anonymousViews" to true,
            "reactions" to true,
        )
    private val gates = ConcurrentLinkedQueue<Gate>()
    private val reads = ConcurrentLinkedQueue<Gate>()
    private var refusesSaves = false
    private var refusesReads = false
    private var server: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun snapshot(): String =
        synchronized(state) {
            state.entries.joinToString(",", "{", "}") { (key, value) -> "\"$key\":$value" }
        }

    private fun change(body: String) {
        val match = checkNotNull(Regex(""""(\w+)":(true|false)""").find(body))
        synchronized(state) { state[match.groupValues[1]] = match.groupValues[2].toBoolean() }
    }

    private fun model(): NotificationSettingsModel {
        val started = ApiServer { request ->
            when (request.method) {
                "PATCH" -> {
                    gates.poll()?.let { gate ->
                        gate.arrived.complete(Unit)
                        runBlocking { gate.release.await() }
                    }
                    if (refusesSaves) {
                        Reply(500)
                    } else {
                        change(request.body)
                        json(snapshot())
                    }
                }
                else -> {
                    val read = snapshot()
                    reads.poll()?.let { gate ->
                        gate.arrived.complete(Unit)
                        runBlocking { gate.release.await() }
                    }
                    if (refusesReads) Reply(500) else json(read)
                }
            }
        }
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        return NotificationSettingsModel(api, clock.scope)
    }

    private fun preferences(views: Boolean = true, reactions: Boolean = true) =
        NotificationPreferences(
            comments = true,
            replies = true,
            views = views,
            anonymousViews = true,
            reactions = reactions,
        )

    private fun saves(): List<String> =
        checkNotNull(server).requests.filter { it.method == "PATCH" }.map { it.body }

    private fun hold(): Gate = Gate().also(gates::add)

    @Test
    fun loadingShowsTheServerPreferences() = runBlocking {
        val model = model()

        model.load().join()

        assertEquals(preferences(), model.preferences)
        assertNull(model.loadError)
        assertEquals(
            "/api/mobile/user/notification-preferences",
            checkNotNull(server).requests.single().path,
        )
    }

    @Test
    fun aReadAskedForBeforeAChangeDoesNotUndoIt() = runBlocking {
        val model = model()
        model.load().join()
        val read = Gate().also(reads::add)

        val refresh = model.load()
        read.arrived.await()
        checkNotNull(model.set(Kind.VIEWS, enabled = false)).join()
        assertEquals(preferences(views = false), model.preferences)
        read.release.complete(Unit)
        refresh.join()

        assertEquals(preferences(views = false), model.preferences)
        model.load().join()
        assertEquals(preferences(views = false), model.preferences)
    }

    @Test
    fun aSwitchSavesOnlyItsOwnKey() = runBlocking {
        val model = model()
        model.load().join()

        checkNotNull(model.set(Kind.VIEWS, enabled = false)).join()

        assertEquals(listOf("""{"views":false}"""), saves())
        assertEquals(preferences(views = false), model.preferences)
        assertFalse(model.isSaving)
        assertNull(model.error)
    }

    @Test
    fun aSecondChangeWaitsForTheFirstToBeAnswered() = runBlocking {
        val model = model()
        model.load().join()
        val first = hold()
        val second = hold()

        val saving = checkNotNull(model.set(Kind.VIEWS, enabled = false))
        first.arrived.await()
        assertNull(model.set(Kind.REACTIONS, enabled = false))

        assertEquals(1, saves().size)
        assertEquals(preferences(views = false, reactions = false), model.preferences)
        first.release.complete(Unit)
        second.arrived.await()
        second.release.complete(Unit)
        saving.join()

        assertEquals(listOf("""{"views":false}""", """{"reactions":false}"""), saves())
        assertEquals(preferences(views = false, reactions = false), model.preferences)
    }

    @Test
    fun anEarlierReplyCannotRevertALaterSwitch() = runBlocking {
        val model = model()
        model.load().join()
        val first = hold()
        val second = hold()

        val saving = checkNotNull(model.set(Kind.VIEWS, enabled = false))
        first.arrived.await()
        model.set(Kind.REACTIONS, enabled = false)
        first.release.complete(Unit)
        second.arrived.await()

        assertEquals(preferences(views = false, reactions = false), model.preferences)
        second.release.complete(Unit)
        saving.join()
        assertEquals(preferences(views = false, reactions = false), model.preferences)
    }

    @Test
    fun switchingBackAndForthEndsWhereTheUserLeftIt() = runBlocking {
        val model = model()
        model.load().join()
        val first = hold()

        val saving = checkNotNull(model.set(Kind.VIEWS, enabled = false))
        first.arrived.await()
        model.set(Kind.VIEWS, enabled = true)
        model.set(Kind.VIEWS, enabled = false)
        first.release.complete(Unit)
        saving.join()

        assertEquals(
            listOf("""{"views":false}""", """{"views":true}""", """{"views":false}"""),
            saves(),
        )
        assertEquals(preferences(views = false), model.preferences)
    }

    @Test
    fun aRefreshDuringASaveKeepsTheSwitches() = runBlocking {
        val model = model()
        model.load().join()
        val first = hold()

        val saving = checkNotNull(model.set(Kind.VIEWS, enabled = false))
        first.arrived.await()
        model.load().join()

        assertEquals(preferences(views = false), model.preferences)
        first.release.complete(Unit)
        saving.join()
        assertEquals(preferences(views = false), model.preferences)
    }

    @Test
    fun aReadThatOverlapsASaveAndAnswersLastDoesNotUndoIt() = runBlocking {
        val model = model()
        model.load().join()
        val first = hold()
        val read = Gate().also(reads::add)

        val saving = checkNotNull(model.set(Kind.VIEWS, enabled = false))
        first.arrived.await()
        val refresh = model.load()
        read.arrived.await()
        first.release.complete(Unit)
        saving.join()
        assertEquals(preferences(views = false), model.preferences)
        read.release.complete(Unit)
        refresh.join()

        assertEquals(preferences(views = false), model.preferences)
    }

    @Test
    fun aFailedSaveDropsTheQueueAndShowsTheServerState() = runBlocking {
        val model = model()
        model.load().join()
        val first = hold()
        refusesSaves = true

        val saving = checkNotNull(model.set(Kind.VIEWS, enabled = false))
        first.arrived.await()
        model.set(Kind.REACTIONS, enabled = false)
        first.release.complete(Unit)
        saving.join()

        assertEquals(listOf("""{"views":false}"""), saves())
        assertEquals(preferences(), model.preferences)
        assertEquals(CapApiError.Server(500).description, model.error)
        assertFalse(model.isSaving)
    }

    @Test
    fun aFailedSaveFallsBackToTheLastConfirmedStateWhenTheServerCannotBeRead() = runBlocking {
        val model = model()
        model.load().join()
        checkNotNull(model.set(Kind.VIEWS, enabled = false)).join()
        refusesSaves = true
        refusesReads = true

        checkNotNull(model.set(Kind.REACTIONS, enabled = false)).join()

        assertEquals(preferences(views = false), model.preferences)
        assertEquals(CapApiError.Server(500).description, model.error)
    }

    @Test
    fun theNextChangeClearsTheError() = runBlocking {
        val model = model()
        model.load().join()
        refusesSaves = true
        checkNotNull(model.set(Kind.VIEWS, enabled = false)).join()
        refusesSaves = false

        checkNotNull(model.set(Kind.REACTIONS, enabled = false)).join()

        assertNull(model.error)
        assertEquals(preferences(reactions = false), model.preferences)
    }

    @Test
    fun aFailedLoadIsRememberedBesideWhatWasLoadedBefore() = runBlocking {
        val model = model()
        refusesReads = true
        model.load().join()
        assertEquals(CapApiError.Server(500), model.loadError)
        assertNull(model.preferences)

        refusesReads = false
        model.load().join()
        assertNull(model.loadError)
        assertNotNull(model.preferences)

        refusesReads = true
        model.load().join()
        assertEquals(CapApiError.Server(500), model.loadError)
        assertEquals(preferences(), model.preferences)
    }

    @Test
    fun switchingBeforeTheFirstLoadDoesNothing() {
        val model = model()

        assertNull(model.set(Kind.VIEWS, enabled = false))

        assertNull(model.preferences)
        assertEquals(0, checkNotNull(server).requests.size)
    }
}
