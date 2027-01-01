package so.cap.mobile.features.settings

import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.HeldReply
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples
import so.cap.mobile.app.SessionModel

class SettingsRequestsTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private var server: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun session(handler: (RecordedRequest) -> Reply?): SessionModel {
        val started = ApiServer { request ->
            handler(request)
                ?: when (request.path) {
                    "/api/mobile/bootstrap" -> json(Samples.bootstrap())
                    "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
                    else -> json("{}", status = 404)
                }
        }
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        return SessionModel(api, SnapshotCache(folder.root), Samples.richie, clock.scope)
    }

    private fun screen() = CoroutineScope(clock.scope.coroutineContext + Job())

    private suspend fun started(screen: CoroutineScope, request: suspend () -> Job?): Job {
        val work = CompletableDeferred<Job?>()
        screen.launch { work.complete(request()) }
        return checkNotNull(work.await())
    }

    @Test
    fun aSavedNameReachesTheAppEvenAfterTheScreenIsGone() = runBlocking {
        val renamed = Samples.bootstrap(userName = "Ricardo")
        val user = renamed.substringAfter("\"user\":").substringBefore(",\"organizations\"")
        val held = HeldReply(json(user))
        val session = session { if (it.path == "/api/mobile/user/profile") held.answer() else null }
        session.start()?.join()
        val model = ProfileModel(session)
        val screen = screen()

        val work = started(screen) { model.save("Ricardo", "", "Invalid", "Saved") }
        held.arrived.await()
        screen.cancel()
        held.release.complete(Unit)
        work.join()

        assertEquals("Ricardo", session.bootstrap?.user?.name)
        assertEquals("Saved", session.toasts.current.value?.message)
        assertFalse(model.isSaving)
    }

    @Test
    fun aNameSavedWhileThePhotoChangesIsNotUndoneByThePhotoAnswer() = runBlocking {
        val photo = HeldReply(json(user("Richie")))
        val answered = CopyOnWriteArrayList<String>()
        val session = session { request ->
            when (request.path) {
                "/api/mobile/user/profile/image" -> photo.answer()
                "/api/mobile/user/profile" -> json(user("Ricardo"))
                else -> null
            }?.also { answered += request.method }
        }
        session.start()?.join()
        val model = ProfileModel(session)

        val removing = model.updateImage({ session.api.removeProfileImage() }, "Removed")
        photo.arrived.await()
        val saving = checkNotNull(model.save("Ricardo", "", "Invalid", "Saved"))
        session.api.plan()
        photo.release.complete(Unit)
        removing.join()
        saving.join()

        assertEquals(listOf("DELETE", "PATCH"), answered)
        assertEquals("Ricardo", session.bootstrap?.user?.name)
    }

    @Test
    fun aPhotoChangeFromAnEarlierVisitCannotUndoANameSavedOnTheNext() = runBlocking {
        val photo = HeldReply(json(user("Richie")))
        val answered = CopyOnWriteArrayList<String>()
        val session = session { request ->
            when (request.path) {
                "/api/mobile/user/profile/image" -> photo.answer()
                "/api/mobile/user/profile" -> json(user("Ricardo"))
                else -> null
            }?.also { answered += request.method }
        }
        session.start()?.join()

        val removing =
            ProfileModel(session).updateImage({ session.api.removeProfileImage() }, "Removed")
        photo.arrived.await()
        val saving = checkNotNull(ProfileModel(session).save("Ricardo", "", "Invalid", "Saved"))
        session.api.plan()
        photo.release.complete(Unit)
        removing.join()
        saving.join()

        assertEquals(listOf("DELETE", "PATCH"), answered)
        assertEquals("Ricardo", session.bootstrap?.user?.name)
    }

    @Test
    fun anOlderFreePlanReplyCannotUndoANewerUpgrade() = runBlocking {
        val older = HeldReply(json(Samples.plan(upgraded = false)))
        val asked = AtomicInteger()
        val session = session { request ->
            if (request.path != "/api/desktop/plan") return@session null
            if (asked.incrementAndGet() == 2) older.answer()
            else json(Samples.plan(upgraded = true))
        }
        session.start()?.join()

        val first = session.refreshPlan()
        older.arrived.await()
        session.refreshPlan().join()
        older.release.complete(Unit)
        first.join()

        assertEquals(true, session.plan?.upgraded)
    }

    private fun user(name: String) =
        Samples.bootstrap(userName = name)
            .substringAfter("\"user\":")
            .substringBefore(",\"organizations\"")

    @Test
    fun anAccountDeletionTheServerAcceptedSignsOutEvenAfterTheScreenIsGone() = runBlocking {
        val held = HeldReply(json("""{"success":true}"""))
        val session = session {
            if (it.path == "/api/mobile/user/account-deletion") held.answer() else null
        }
        session.start()?.join()
        val model = AccountDeletionModel(session)
        val signedOut = CompletableDeferred<Unit>()
        val screen = screen()

        val work = started(screen) { model.delete { signedOut.complete(Unit) } }
        held.arrived.await()
        screen.cancel()
        held.release.complete(Unit)
        work.join()

        assertTrue(signedOut.isCompleted)
        assertFalse(model.isDeleting)
        assertEquals(
            1,
            checkNotNull(server).requests.count { it.path == "/api/mobile/user/account-deletion" },
        )
    }
}
