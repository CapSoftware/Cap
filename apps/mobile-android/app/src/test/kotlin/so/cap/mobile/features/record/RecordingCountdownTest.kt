package so.cap.mobile.features.record

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class RecordingCountdownTest {
    @Test
    fun zeroSecondsStartsImmediately() = runTest {
        var started = false
        val countdown = RecordingCountdown(backgroundScope)

        assertTrue(countdown.start(0) { started = true })

        assertTrue(started)
        assertEquals(null, countdown.remaining)
    }

    @Test
    fun aThreeSecondCountdownWaitsForThreeTicksBeforeStarting() = runTest {
        var started = false
        val countdown =
            RecordingCountdown(
                backgroundScope,
                tickMillis = 900,
                StandardTestDispatcher(testScheduler),
            )

        countdown.start(3) { started = true }
        runCurrent()

        assertEquals(3, countdown.remaining)
        assertFalse(started)
        advanceTimeBy(900)
        runCurrent()
        assertEquals(2, countdown.remaining)
        assertFalse(started)
        advanceTimeBy(900)
        runCurrent()
        assertEquals(1, countdown.remaining)
        assertFalse(started)
        advanceTimeBy(900)
        runCurrent()
        assertEquals(null, countdown.remaining)
        assertTrue(started)
    }

    @Test
    fun cancellingWhileTheStartActionIsRunningStopsBeforeItFinishes() = runTest {
        val actionStarted = CompletableDeferred<Unit>()
        val finishAction = CompletableDeferred<Unit>()
        var finished = false
        val countdown = RecordingCountdown(backgroundScope)

        countdown.start(0) {
            actionStarted.complete(Unit)
            finishAction.await()
            finished = true
        }
        actionStarted.await()
        countdown.cancel()
        finishAction.complete(Unit)
        advanceUntilIdle()

        assertFalse(finished)
    }

    @Test
    fun cancellingTheCountdownPreventsRecording() = runTest {
        var started = false
        val countdown =
            RecordingCountdown(
                backgroundScope,
                tickMillis = 900,
                StandardTestDispatcher(testScheduler),
            )

        countdown.start(3) { started = true }
        runCurrent()
        countdown.cancel()
        advanceUntilIdle()

        assertFalse(started)
        assertEquals(null, countdown.remaining)
    }
}
