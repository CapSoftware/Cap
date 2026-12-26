package so.cap.mobile.features.studio

import java.util.concurrent.atomic.AtomicReference
import kotlin.concurrent.thread

/**
 * Does [work] here and [other] on a thread of its own, and returns when both are done. When either
 * fails the other is stopped, and what is thrown is what failed first: stopping a side makes it
 * fail too, and that says nothing.
 */
internal fun beside(
    name: String,
    onStart: (Thread) -> Unit,
    other: () -> Unit,
    work: () -> Unit,
) {
    val failure = AtomicReference<Exception>()
    val here = Thread.currentThread()
    val there =
        thread(start = false, name = name) {
            try {
                other()
            } catch (error: Exception) {
                if (failure.compareAndSet(null, error)) here.interrupt()
            }
        }
    onStart(there)
    there.start()
    try {
        work()
        there.join()
    } catch (error: Exception) {
        if (failure.compareAndSet(null, error)) there.interrupt()
    }
    there.joinWhole()
    failure.get()?.let {
        Thread.interrupted()
        throw it
    }
}

private fun Thread.joinWhole() {
    while (isAlive) {
        try {
            join()
        } catch (_: InterruptedException) {}
    }
}
