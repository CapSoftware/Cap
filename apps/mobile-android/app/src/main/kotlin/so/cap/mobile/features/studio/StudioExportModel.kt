package so.cap.mobile.features.studio

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File

class StudioExportModel(private val editor: StudioEditorModel) {
    enum class Stage {
        CHOOSING,
        EXPORTING,
        DONE,
    }

    var isOpen by mutableStateOf(false)
        private set

    var quality by mutableStateOf(ExportQuality.FULL_HD)
        private set

    var motionBlur by mutableStateOf(true)
        private set

    var stage by mutableStateOf(Stage.CHOOSING)
        private set

    var progress by mutableStateOf<Float?>(null)
        private set

    var file by mutableStateOf<File?>(null)
        private set

    private var running: StudioExportHandle? = null

    val outputOpen: Boolean
        get() = isOpen && stage != Stage.CHOOSING

    val offersMotionBlur: Boolean
        get() = editor.project.zoomSegments.isNotEmpty()

    fun open() {
        editor.pause()
        editor.closePanel()
        editor.clearSelection()
        stage = Stage.CHOOSING
        progress = null
        file = null
        isOpen = true
    }

    fun choose(next: ExportQuality) {
        quality = next
    }

    fun blur(on: Boolean) {
        motionBlur = on
    }

    fun start(begin: () -> StudioExportHandle) {
        if (running != null || stage == Stage.EXPORTING) return
        editor.pause()
        file = null
        progress = 0f
        stage = Stage.EXPORTING
        running = begin()
    }

    fun progressed(fraction: Float) {
        if (stage == Stage.EXPORTING) progress = fraction.coerceIn(0f, 1f)
    }

    fun finished(done: File) {
        if (stage != Stage.EXPORTING) return
        running = null
        progress = null
        file = done
        stage = Stage.DONE
    }

    fun failed() {
        running = null
        progress = null
        if (stage == Stage.EXPORTING) stage = Stage.CHOOSING
    }

    fun cancel() {
        val active = running
        running = null
        active?.cancel()
        progress = null
        if (stage == Stage.EXPORTING) stage = Stage.CHOOSING
    }

    fun dismiss() {
        cancel()
        file = null
        stage = Stage.CHOOSING
        isOpen = false
    }
}
