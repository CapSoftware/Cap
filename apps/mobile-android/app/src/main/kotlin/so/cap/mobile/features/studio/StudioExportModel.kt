package so.cap.mobile.features.studio

import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.kit.ExportSize
import so.cap.kit.SocialAspect
import so.cap.kit.StudioLayout
import so.cap.kit.leavesPictureAlone
import so.cap.kit.reframed
import so.cap.media.VideoFormat
import so.cap.mobile.R
import so.cap.mobile.app.UploadJob

data class ExportProgress(
    val files: List<SocialAspect?>,
    val index: Int,
    val fraction: Float,
    /** Seconds left, once that can be told. */
    val remaining: Long? = null,
)

enum class ExportQuality(@StringRes val label: Int, val longEdge: Int, val shortEdge: Int) {
    HD(R.string.export_quality_720, 1280, 720),
    FULL_HD(R.string.export_quality_1080, 1920, 1080),
}

/** Where a finished export goes without being asked again. */
enum class ExportDestination {
    LINK,
    PHONE,
}

class StudioExportModel(
    private val editor: StudioEditorModel,
    private val recordedBytes: Long = 0,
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

    val motionBlur
        get() = editor.motionBlur

    var stage by mutableStateOf(Stage.CHOOSING)
        private set

    var progress by mutableStateOf<ExportProgress?>(null)
        private set

    var files by mutableStateOf<List<File>>(emptyList())
        private set

    var unsaved by mutableStateOf<List<File>>(emptyList())
        private set

    var destination by mutableStateOf<ExportDestination?>(null)
        private set

    /** The upload that carries the link, once there is one. */
    var upload by mutableStateOf<UploadJob?>(null)
        private set

    var saved by mutableStateOf<Saved?>(null)
        private set

    private var running: StudioExportHandle? = null
    private var saving = false

    val canLink
        get() = format != ExportFormat.ALL

    fun open() {
        editor.pause()
        editor.closePanel()
        editor.clearSelection()
        editor.reframe?.let { format = ExportFormat.of(it) }
        stage = Stage.CHOOSING
        progress = null
        startOver()
        isOpen = true
        showShape()
    }

    private fun startOver() {
        files = emptyList()
        unsaved = emptyList()
        destination = null
        upload = null
        saved = null
    }

    private fun showShape() {
        editor.showReframe(format.aspects.first())
    }

    /** About how many bytes the chosen shape takes at [quality], or null if that can't be told. */
    fun size(quality: ExportQuality): Long? {
        val project = editor.project
        val screen = project.recording.screen
        val recorded = VideoFormat.studioBitrate(screen.width, screen.height)
        return format.aspects
            .map { aspect ->
                val shape = project.reframed(aspect)
                val (width, height) =
                    StudioLayout.exportSize(
                        StudioLayout.baseSize(shape),
                        quality.longEdge,
                        quality.shortEdge,
                    )
                val copied =
                    shape.leavesPictureAlone &&
                        !shape.captions.enabled &&
                        minOf(screen.width, screen.height) <= quality.shortEdge
                ExportSize.bytes(
                    editor.timeline,
                    recordedBytes,
                    recorded,
                    if (copied) recorded else drawnBitrate(width, height),
                    project.recording.microphone,
                ) ?: return null
            }
            .sum()
    }

    fun choose(next: ExportFormat) {
        format = next
        startOver()
        showShape()
    }

    fun choose(next: ExportQuality) {
        quality = next
        startOver()
    }

    fun start(
        to: ExportDestination? = null,
        begin: (List<SocialAspect?>) -> StudioExportHandle,
    ) {
        if (running != null || saving || stage == Stage.EXPORTING) return
        editor.pause()
        startOver()
        destination = to
        progress = ExportProgress(format.aspects, 0, 0f)
        stage = Stage.EXPORTING
        running = begin(format.aspects)
    }

    /** Shows an export that began before this editor opened. */
    fun follow(request: StudioExportRequest, handle: StudioExportHandle) {
        if (stage == Stage.EXPORTING) return
        open()
        quality = request.quality
        format =
            if (request.aspects.size > 1) ExportFormat.ALL
            else ExportFormat.of(request.aspects.single())
        editor.motionBlur = request.motionBlur
        destination = request.destination
        progress = ExportProgress(request.aspects, 0, 0f)
        stage = Stage.EXPORTING
        running = handle
        showShape()
    }

    fun progressed(index: Int, fraction: Float, remaining: Long? = null) {
        val before = progress ?: return
        if (stage != Stage.EXPORTING) return
        progress = before.copy(index = index, fraction = fraction, remaining = remaining)
        if (index != before.index) editor.showReframe(before.files[index])
    }

    fun finished(done: List<File>) {
        if (stage != Stage.EXPORTING) return
        running = null
        progress = null
        files = done
        stage = Stage.DONE
        showShape()
    }

    fun uploading(job: UploadJob?) {
        upload = job
    }

    /** Where the finished video still has to go. Asking takes the errand, so it runs once. */
    fun takeDestination(): ExportDestination? = destination.also { destination = null }

    /** The finished video already went where it was asked to. */
    fun delivered(delivery: StudioDelivery) {
        destination = null
        when (delivery) {
            is StudioDelivery.Link -> upload = delivery.upload
            StudioDelivery.Phone -> saved = Saved(files.size, files.size)
        }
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
        startOver()
        stage = Stage.CHOOSING
        isOpen = false
        editor.showReframe(null)
    }

    suspend fun save(toSave: List<File>): Saved? {
        if (saving) return null
        saving = true
        val missing =
            try {
                withContext(Dispatchers.IO) { toSave.filterNot(saveFile) }
            } finally {
                saving = false
            }
        unsaved = missing
        val total = maxOf(files.size, toSave.size)
        return Saved(total - missing.size, total).also { saved = it }
    }
}
