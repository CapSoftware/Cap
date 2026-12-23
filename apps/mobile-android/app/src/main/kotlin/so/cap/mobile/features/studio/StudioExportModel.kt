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
    private val saveFile: (File) -> Boolean = { true },
) {
    enum class Stage {
        CHOOSING,
        EXPORTING,
        DONE,
    }

    data class Saved(val count: Int, val total: Int)

    var isOpen by mutableStateOf(false)
        private set

    var quality by mutableStateOf(ExportQuality.FULL_HD)
        private set

    var format by mutableStateOf(ExportFormat.ORIGINAL)
        private set

    var motionBlur by mutableStateOf(true)
        private set

    var stage by mutableStateOf(Stage.CHOOSING)
        private set

    var progress by mutableStateOf<ExportProgress?>(null)
        private set

    var files by mutableStateOf<List<File>>(emptyList())
        private set

    var unsaved by mutableStateOf<List<File>>(emptyList())
        private set

    private var running: StudioExportHandle? = null
    private var saving = false

    val outputOpen
        get() = isOpen && stage != Stage.CHOOSING

    val canUpload
        get() = format != ExportFormat.ALL

    val offersMotionBlur
        get() = editor.project.zoomSegments.isNotEmpty()

    fun open() {
        editor.pause()
        editor.closePanel()
        editor.clearSelection()
        format = if (editor.exportAll) ExportFormat.ALL else ExportFormat.of(editor.reframe)
        stage = Stage.CHOOSING
        progress = null
        files = emptyList()
        unsaved = emptyList()
        isOpen = true
    }

    fun choose(next: ExportFormat) {
        format = next
        files = emptyList()
        unsaved = emptyList()
        editor.exportAll(next == ExportFormat.ALL)
        if (next != ExportFormat.ALL) editor.showReframe(next.aspects.single())
    }

    fun choose(next: ExportQuality) {
        quality = next
        files = emptyList()
        unsaved = emptyList()
    }

    fun blur(on: Boolean) {
        motionBlur = on
        files = emptyList()
        unsaved = emptyList()
    }

    fun start(begin: (List<SocialAspect?>) -> StudioExportHandle) {
        if (running != null || saving || stage == Stage.EXPORTING) return
        editor.pause()
        files = emptyList()
        unsaved = emptyList()
        progress = ExportProgress(format.aspects, 0, 0f)
        stage = Stage.EXPORTING
        running = begin(format.aspects)
    }

    /** Shows an export that began before this editor opened. */
    fun follow(request: StudioExportRequest, handle: StudioExportHandle) {
        if (stage == Stage.EXPORTING) return
        quality = request.quality
        format =
            request.aspects.singleOrNull().let { single ->
                if (request.aspects.size > 1) ExportFormat.ALL else ExportFormat.of(single)
            }
        motionBlur = request.motionBlur
        files = emptyList()
        unsaved = emptyList()
        progress = ExportProgress(request.aspects, 0, 0f)
        stage = Stage.EXPORTING
        running = handle
        isOpen = true
    }

    fun progressed(index: Int, fraction: Float, remaining: Long? = null) {
        if (stage == Stage.EXPORTING)
            progress = progress?.copy(index = index, fraction = fraction, remaining = remaining)
    }

    fun finished(done: List<File>) {
        if (stage != Stage.EXPORTING) return
        running = null
        progress = null
        files = done
        stage = Stage.DONE
    }

    fun failed() {
        running = null
        progress = null
        files = emptyList()
        if (stage == Stage.EXPORTING) stage = Stage.CHOOSING
    }

    fun cancel() {
        running?.cancel()
        running = null
        progress = null
        files = emptyList()
        if (stage == Stage.EXPORTING) stage = Stage.CHOOSING
    }

    fun dismiss() {
        cancel()
        unsaved = emptyList()
        stage = Stage.CHOOSING
        isOpen = false
    }

    suspend fun save(toSave: List<File>): Saved? {
        if (saving) return null
        saving = true
        val missing = withContext(Dispatchers.IO) { toSave.filterNot(saveFile) }
        saving = false
        unsaved = missing
        return Saved(toSave.size - missing.size, toSave.size)
    }
}
