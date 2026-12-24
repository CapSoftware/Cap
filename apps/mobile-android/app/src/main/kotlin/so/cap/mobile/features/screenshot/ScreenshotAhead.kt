package so.cap.mobile.features.screenshot

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import so.cap.mobile.app.ScreenshotProjects

/** Reads the picture someone asked for ahead of its page, while Cap is still on its way. */
class ScreenshotAhead(private val projects: ScreenshotProjects) {
    private class Read(val id: String, val images: Deferred<ScreenshotImages?>)

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var read: Read? by mutableStateOf(null)

    /** The screenshot that was asked for, until its page takes it. */
    val wanted: String?
        get() = read?.id

    fun start(id: String) {
        read = Read(id, open(id))
    }

    fun take(id: String): Deferred<ScreenshotImages?> {
        val images = read?.takeIf { it.id == id }?.images ?: open(id)
        read = null
        return images
    }

    private fun open(id: String) = scope.async { ScreenshotImages.open(projects.source(id)) }
}
