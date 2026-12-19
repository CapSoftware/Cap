package so.cap.mobile.app

import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class UploadQueueTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()

    @Test
    fun signingOutStopsAnUploadBeingPreparedEvenWhenTheSameUserSignsBackIn() {
        val vault = SessionFiles(folder.root).vault()
        vault.replace(Samples.richie)
        val queue = UploadQueue(clock.scope, vault)
        val created = CompletableDeferred<Unit>()
        var saved = false
        queue.switchTo(Samples.richie.userId)
        queue.launch(UploadJob("Clip")) {
            created.await()
            saved = true
        }

        vault.clear()
        vault.replace(Samples.richie)
        assertTrue(queue.switchTo(Samples.richie.userId))
        created.complete(Unit)

        assertFalse(saved)
        assertTrue(queue.jobs.isEmpty())
    }

    @Test
    fun theSameUserAttachingAgainKeepsItsUploads() {
        val vault = SessionFiles(folder.root).vault()
        vault.replace(Samples.richie)
        val queue = UploadQueue(clock.scope, vault)
        val created = CompletableDeferred<Unit>()
        var saved = false
        queue.switchTo(Samples.richie.userId)
        val job = UploadJob("Clip")
        queue.launch(job) {
            created.await()
            saved = true
        }

        vault.replace(Samples.richie)
        assertFalse(queue.switchTo(Samples.richie.userId))
        created.complete(Unit)

        assertTrue(saved)
        assertEquals(listOf(job), queue.jobs.toList())
    }
}
