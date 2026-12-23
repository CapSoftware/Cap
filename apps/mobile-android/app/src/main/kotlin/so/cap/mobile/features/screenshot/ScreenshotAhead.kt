package so.cap.mobile.features.screenshot

import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import so.cap.mobile.app.ScreenshotProjects

/** Reads one picture ahead of its page, while Cap is still on its way to the screen. */
class ScreenshotAhead(private val projects: ScreenshotProjects) {
    private class Read(val id: String, val images: Deferred<ScreenshotImages?>)

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val read = AtomicReference<Read?>()

    fun start(id: String) =
        read.set(Read(id, scope.async { ScreenshotImages.open(projects.source(id)) }))

    suspend fun take(id: String): ScreenshotImages? {
        val ahead = read.getAndSet(null)?.takeIf { it.id == id }
        return if (ahead != null) ahead.images.await()
        else ScreenshotImages.open(projects.source(id))
    }
}
