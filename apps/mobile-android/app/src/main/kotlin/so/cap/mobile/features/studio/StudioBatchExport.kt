package so.cap.mobile.features.studio

import android.content.Context
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import so.cap.kit.CaptionTrack
import so.cap.kit.SocialAspect
import so.cap.kit.StudioProject
import so.cap.kit.reframed

data class StudioBatchItem(val aspect: SocialAspect?, val out: File)

sealed interface StudioBatchResult {
    data class Done(val files: List<File>) : StudioBatchResult

    data class Failed(val message: Int) : StudioBatchResult
}

class StudioBatch internal constructor(private val items: List<StudioBatchItem>) {
    internal var current: StudioExport? = null
    internal var owner: Job? = null
    internal var running = true
        private set

    fun cancel() {
        if (!running) return
        stop()
        current?.cancel()
        items.forEach { it.out.delete() }
    }

    internal fun stop() {
        running = false
        owner?.cancel()
    }
}

fun startStudioBatch(
    context: Context,
    project: StudioProject,
    screen: File,
    camera: File?,
    quality: ExportQuality,
    motionBlur: Boolean,
    captions: CaptionTrack?,
    items: List<StudioBatchItem>,
    scope: CoroutineScope,
    onProgress: (index: Int, fraction: Float) -> Unit,
    onFinished: (StudioBatchResult) -> Unit,
    ready: suspend () -> StudioProject = { project },
): StudioBatch {
    val batch = StudioBatch(items)
    var edit = project
    fun run(index: Int) {
        if (!batch.running) return
        if (!scope.isActive) {
            batch.cancel()
            return
        }
        if (index == items.size) {
            batch.stop()
            onFinished(StudioBatchResult.Done(items.map { it.out }))
            return
        }
        val item = items[index]
        onProgress(index, 0f)
        batch.current =
            startStudioExport(
                context,
                edit.reframed(item.aspect),
                screen,
                camera,
                quality,
                motionBlur,
                captions,
                item.out,
                scope,
                onProgress = { onProgress(index, it) },
                onFinished = { result ->
                    when (result) {
                        is StudioExportResult.Done -> run(index + 1)
                        is StudioExportResult.Failed -> {
                            batch.stop()
                            items.forEach { it.out.delete() }
                            onFinished(StudioBatchResult.Failed(result.message))
                        }
                    }
                },
            )
    }
    batch.owner = scope.launch {
        try {
            awaitCancellation()
        } finally {
            batch.cancel()
        }
    }
    scope.launch {
        edit = ready()
        run(0)
    }
    return batch
}
