package so.cap.mobile.app

import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.CapApi
import so.cap.mobile.app.ApiServer.Companion.json

class UploadQueueWatchTest {
    private val clock = ModelClock()
    private var server: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun watchAnImportThatNeverFinishes(
        queue: UploadQueue,
        cleared: MutableList<String>,
    ): Job {
        val firstCheck = CompletableDeferred<Unit>()
        val started = ApiServer {
            firstCheck.complete(Unit)
            json(Samples.statuses("cap_loom" to Samples.processing(40)))
        }
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        val watch =
            queue.watch("cap_loom", onEnd = { cleared += "cap_loom" }) {
                watchLoomImport(api, "cap_loom", progress = {}, imported = {}, failed = {})
            }
        clock.advance(5.seconds)
        runBlocking { firstCheck.await() }
        return watch
    }

    @Test
    fun signingOutStopsALoomImportWatchAndClearsItsNotification() {
        val queue = UploadQueue(clock.scope)
        queue.switchTo("user_a")
        val cleared = mutableListOf<String>()
        val watch = watchAnImportThatNeverFinishes(queue, cleared)

        queue.end()
        clock.advance(60.seconds)

        assertTrue(watch.isCancelled)
        assertEquals(listOf("cap_loom"), cleared)
        assertEquals(1, checkNotNull(server).count("POST", "/api/mobile/caps/statuses"))
    }

    @Test
    fun anotherUserAttachingStopsALoomImportWatchAndClearsItsNotification() {
        val queue = UploadQueue(clock.scope)
        queue.switchTo("user_a")
        val cleared = mutableListOf<String>()
        val watch = watchAnImportThatNeverFinishes(queue, cleared)

        queue.switchTo("user_b")
        clock.advance(60.seconds)

        assertTrue(watch.isCancelled)
        assertEquals(listOf("cap_loom"), cleared)
    }
}
