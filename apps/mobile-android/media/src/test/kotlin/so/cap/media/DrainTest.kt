package so.cap.media

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.currentTime
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class DrainTest {
    @Test
    fun aDrainThatNeverAnswersEndsWithWhatWasKept() = runTest {
        var releases = 0
        val ended = CompletableDeferred<Result<Double>>()
        val drain = Drain(backgroundScope) { releases += 1 }

        drain.start(pendingUs = 0, completion = { ended.complete(it) }, keep = { 3.2 })

        val failure = ended.await().exceptionOrNull() as SegmentWriterException
        assertEquals(SegmentWriterException.Reason.UNFINISHED, failure.reason)
        assertEquals(3.2, failure.keptSeconds, 0.0)
        assertEquals(1, releases)
        assertEquals(Drain.deadlineMillis(0), currentTime)
    }

    @Test
    fun aSlowDrainWithinItsBacklogFinishes() = runTest {
        var releases = 0
        val ended = CompletableDeferred<Result<Double>>()
        val drain = Drain(backgroundScope) { releases += 1 }
        val frames = 90
        val frameMillis = 1_000L / 30

        drain.start(
            pendingUs = frames * frameMillis * 1_000,
            completion = { ended.complete(it) },
            keep = { 0.0 },
        )
        repeat(frames) { delay(frameMillis * 2) }
        drain.end(Result.success(3.0))
        advanceUntilIdle()

        assertTrue(currentTime > FLAT_CAP_MILLIS)
        assertEquals(3.0, ended.await().getOrThrow(), 0.0)
        assertEquals(1, releases)
    }

    private companion object {
        const val FLAT_CAP_MILLIS = 2_000L
    }
}
