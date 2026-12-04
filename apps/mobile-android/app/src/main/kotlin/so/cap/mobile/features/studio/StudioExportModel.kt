package so.cap.mobile.features.studio

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.kit.SocialAspect

class StudioExportModel(
    private val editor: StudioEditorModel,
    private val saveFile: (File) -> Boolean,
) {
    data class Saved(val count: Int, val total: Int)

    var isOpen by mutableStateOf(false)
        private set

    var quality by mutableStateOf(ExportQuality.FULL_HD)
        private set

    var format by mutableStateOf(ExportFormat.ORIGINAL)
        private set

    var motionBlur by mutableStateOf(true)
        private set

    var progress by mutableStateOf<ExportProgress?>(null)
        private set

    var unsaved by mutableStateOf<List<File>>(emptyList())
        private set

    private var running: StudioBatch? = null
    private var saving = false

    val canUpload: Boolean
        get() = format != ExportFormat.ALL

    val offersMotionBlur: Boolean
        get() = editor.project.zoomSegments.isNotEmpty()

    fun open() {
        editor.pause()
        format = if (editor.exportAll) ExportFormat.ALL else ExportFormat.of(editor.reframe)
        isOpen = true
    }

    fun choose(next: ExportFormat) {
        format = next
        unsaved = emptyList()
        editor.exportAll(next == ExportFormat.ALL)
        if (next != ExportFormat.ALL) editor.showReframe(next.aspects.single())
    }

    fun choose(next: ExportQuality) {
        quality = next
        unsaved = emptyList()
    }

    fun blur(on: Boolean) {
        motionBlur = on
        unsaved = emptyList()
    }

    fun start(begin: (List<SocialAspect?>) -> StudioBatch) {
        if (running != null || saving) return
        editor.pause()
        unsaved = emptyList()
        progress = ExportProgress(format.aspects, 0, 0f)
        running = begin(format.aspects)
    }

    fun progressed(index: Int, fraction: Float) {
        progress = progress?.copy(index = index, fraction = fraction)
    }

    fun finished(closing: Boolean) {
        running = null
        progress = null
        if (closing) isOpen = false
    }

    fun cancel() {
        running?.cancel()
        running = null
        progress = null
    }

    fun dismiss() {
        cancel()
        unsaved = emptyList()
        isOpen = false
    }

    suspend fun save(files: List<File>): Saved? {
        if (saving) return null
        saving = true
        val missing = withContext(Dispatchers.IO) { files.filterNot(saveFile) }
        saving = false
        unsaved = missing
        isOpen = missing.isNotEmpty()
        return Saved(files.size - missing.size, files.size)
    }
}
