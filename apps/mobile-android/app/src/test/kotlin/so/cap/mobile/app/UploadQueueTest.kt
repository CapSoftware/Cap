package so.cap.mobile.app

import kotlin.time.Duration.Companion.minutes
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.launch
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
    fun aLongPreparationRenewsItsNoticeOnlyUntilHandoff() {
        val handoff = CompletableDeferred<Unit>()
        var posts = 0
        clock.scope.launch {
            withPreparationNotice(show = { posts++ }, visible = { true }) { handoff.await() }
        }

        assertEquals(1, posts)
        clock.advance(5.minutes)
        assertEquals(2, posts)
        clock.advance(5.minutes)
        assertEquals(3, posts)
        handoff.complete(Unit)
        clock.advance(10.minutes)
        assertEquals(3, posts)
    }

    @Test
    fun aDismissedNoticeStaysGoneWhileTheFileIsStillBeingPrepared() {
        val handoff = CompletableDeferred<Unit>()
        var posts = 0
        clock.scope.launch {
            withPreparationNotice(show = { posts++ }, visible = { false }) { handoff.await() }
        }

        clock.advance(15.minutes)
        assertEquals(1, posts)
        handoff.complete(Unit)
    }

    @Test
    fun cancellingAnUploadStopsRenewingItsNotice() {
        val handoff = CompletableDeferred<Unit>()
        var posts = 0
        val task =
            clock.scope.launch {
                withPreparationNotice(show = { posts++ }, visible = { true }) { handoff.await() }
            }

        task.cancel()
        clock.advance(10.minutes)
        assertEquals(1, posts)
    }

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
