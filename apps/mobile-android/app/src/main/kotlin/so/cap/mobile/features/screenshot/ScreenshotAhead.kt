package so.cap.mobile.features.screenshot

import android.content.Context
import android.graphics.Bitmap
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.withTimeoutOrNull
import so.cap.kit.ScreenshotProject
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.app.edited

internal sealed interface Opening {
    data object Reading : Opening

    data object Missing : Opening

    class Ready(
        val project: ScreenshotProject,
        val images: ScreenshotImages,
        val taste: ScreenshotTaste,
    ) : Opening
}

/** Reads the screenshot someone asked for ahead of its page, so the page arrives whole. */
class ScreenshotAhead(context: Context, private val projects: ScreenshotProjects) {
    internal inner class Read(val id: String) {
        var opening: Opening by mutableStateOf(Opening.Reading)
            private set

        private val picture = CompletableDeferred<Bitmap?>()

        private val reading = scope.async {
            try {
                open(id, picture::complete).also { opening = it }
            } finally {
                picture.complete(null)
            }
        }

        /** The picture on its own, when that is all there is to the screenshot. */
        suspend fun plain(): Bitmap? = picture.await()

        suspend fun await() = reading.await()
    }

    internal val preferences by lazy { ScreenshotPreferences(context) }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var read: Read? = null

    internal fun start(id: String): Read =
        read?.takeIf { it.id == id } ?: Read(id).also { read = it }

    /** Waits for it, but not for long: a page of 30,000 rows can finish on its page. */
    suspend fun ready(id: String) {
        withTimeoutOrNull(LONGEST_WAIT) { read?.takeIf { it.id == id }?.await() }
    }

    internal fun take(id: String): Read {
        val taken = read?.takeIf { it.id == id } ?: Read(id)
        read = null
        return taken
    }

    /** For a page that still has its edit, which is newer than what was read. */
    internal fun forget() {
        read = null
    }

    private fun open(id: String, plain: (Bitmap?) -> Unit): Opening {
        val project = projects.load(id) ?: return Opening.Missing
        if (project.edited) plain(null)
        val images =
            ScreenshotImages.open(projects.source(id), seen = plain) ?: return Opening.Missing
        project.annotations.firstNotNullOfOrNull { it.maskType }?.let(images::cover)
        return Opening.Ready(project, images, preferences.taste)
    }

    private companion object {
        const val LONGEST_WAIT = 200L
    }
}
