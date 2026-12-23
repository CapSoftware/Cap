package so.cap.mobile.app

import androidx.lifecycle.SavedStateHandle
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CredentialSnapshot
import so.cap.mobile.app.ApiServer.Companion.json

class UploadQueueWatchTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val rejectedSessions = Channel<CredentialSnapshot>(capacity = 4)
    private val checks = Channel<Unit>(Channel.UNLIMITED)
    private val server = ApiServer { request ->
        if (request.path == "/api/mobile/caps/statuses") checks.trySend(Unit)
        json(Samples.statuses("cap_loom" to Samples.processing(40)))
    }
    private val vault by lazy { SessionFiles(folder.root).vault() }
    private val api =
        CapApi(
            server.environment,
            "Cap-Android/test",
            credentials = { vault.credentials },
            onUnauthorized = { rejectedSessions.trySend(it) },
        )
    private val cleared = mutableListOf<String>()

    @After
    fun stopTheServer() {
        server.close()
    }

    private fun watchAnImportThatNeverFinishes(): Job {
        vault.replace(Samples.richie)
        val queue = UploadQueue(clock.scope, vault)
        queue.switchTo(Samples.richie.userId)
        val watch =
            queue.watch("cap_loom", onEnd = { cleared += "cap_loom" }) {
                watchLoomImport(
                    api,
                    "cap_loom",
                    progress = {},
                    imported = {},
                    failed = {},
                    stopped = {},
                )
            }
        clock.advance(5.seconds)
        runBlocking { checks.receive() }
        return watch
    }

    private fun model() =
        AppModel(
            vault,
            api,
            clock.scope,
            rejectedSessions.receiveAsFlow(),
            removeLocalData = {},
            saved = SavedStateHandle(),
            memory = SignInMemory(folder.root.resolve("sign-in.json")),
        )

    private fun assertStopped(watch: Job) {
        clock.advance(60.seconds)
        assertTrue(watch.isCancelled)
        assertEquals(listOf("cap_loom"), cleared)
        assertEquals(1, server.count("POST", "/api/mobile/caps/statuses"))
    }

    @Test
    fun signingOutStopsALoomImportWatchAndClearsItsNotification() {
        val watch = watchAnImportThatNeverFinishes()
        val model = model()

        runBlocking { checkNotNull(model.signOut()).join() }

        assertStopped(watch)
    }

    @Test
    fun aSessionTheServerRejectsStopsALoomImportWatchAndClearsItsNotification() {
        val watch = watchAnImportThatNeverFinishes()
        val model = model()

        rejectedSessions.trySend(Samples.richie)

        assertTrue(model.phase.value is Phase.SignedOut)
        assertStopped(watch)
    }

    @Test
    fun anotherUserSigningInStopsALoomImportWatchAndClearsItsNotification() {
        val watch = watchAnImportThatNeverFinishes()

        vault.replace(CredentialSnapshot("1f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_sam"))

        assertStopped(watch)
    }

    @Test
    fun theSameUserSigningInAgainKeepsALoomImportWatch() {
        val watch = watchAnImportThatNeverFinishes()

        vault.replace(Samples.richie)

        assertTrue(watch.isActive)
        assertTrue(cleared.isEmpty())
    }

    @Test
    fun aLoomImportStillProcessingWhenCapStopsCheckingClearsItsProgress() = runTest {
        vault.replace(Samples.richie)
        val ended = mutableListOf<String>()

        watchLoomImport(
            api,
            "cap_loom",
            progress = {},
            imported = { ended += "imported" },
            failed = { ended += "failed" },
            stopped = { ended += "stopped" },
        )

        assertEquals(listOf("stopped"), ended)
        assertEquals(120, server.count("POST", "/api/mobile/caps/statuses"))
    }
}
