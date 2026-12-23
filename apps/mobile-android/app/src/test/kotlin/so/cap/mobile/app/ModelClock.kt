package so.cap.mobile.app

import kotlin.time.Duration
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestCoroutineScheduler
import kotlinx.coroutines.test.UnconfinedTestDispatcher

// Time for a model under test only moves when the test moves it. Inside runTest, virtual time
// runs ahead on its own whenever the test is waiting for the loopback server, which would let a
// countdown or a timeout finish before the reply it is racing has arrived.
@OptIn(ExperimentalCoroutinesApi::class)
class ModelClock {
    val scheduler = TestCoroutineScheduler()
    val dispatcher = UnconfinedTestDispatcher(scheduler)
    val scope = CoroutineScope(dispatcher)

    val elapsedMillis: Long
        get() = scheduler.currentTime

    fun advance(duration: Duration) {
        scheduler.advanceTimeBy(duration)
        scheduler.runCurrent()
    }
}
