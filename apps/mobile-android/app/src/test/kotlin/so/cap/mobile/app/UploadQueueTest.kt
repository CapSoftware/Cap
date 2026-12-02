package so.cap.mobile.app

import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class UploadQueueTest {
    private val clock = ModelClock()

    @Test
    fun signingOutStopsAnUploadBeingPreparedEvenWhenTheSameUserSignsBackIn() {
        val queue = UploadQueue(clock.scope)
        val created = CompletableDeferred<Unit>()
        var saved = false
        queue.switchTo("user_1")
        queue.launch(UploadJob("Clip")) {
            created.await()
            saved = true
        }

        queue.end()
        assertTrue(queue.switchTo("user_1"))
        created.complete(Unit)

        assertFalse(saved)
        assertTrue(queue.jobs.isEmpty())
    }

    @Test
    fun theSameUserAttachingAgainKeepsItsUploads() {
        val queue = UploadQueue(clock.scope)
        val created = CompletableDeferred<Unit>()
        var saved = false
        queue.switchTo("user_1")
        val job = UploadJob("Clip")
        queue.launch(job) {
            created.await()
            saved = true
        }

        assertFalse(queue.switchTo("user_1"))
        created.complete(Unit)

        assertTrue(saved)
        assertEquals(listOf(job), queue.jobs.toList())
    }
}
