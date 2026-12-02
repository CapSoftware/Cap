package so.cap.mobile.features.studio

import android.content.Context
import java.io.File
import kotlinx.coroutines.CoroutineScope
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
    internal var cancelled = false
        private set

    fun cancel() {
        cancelled = true
        current?.cancel()
        items.forEach { it.out.delete() }
    }
}

fun startStudioBatch(
    context: Context,
    project: StudioProject,
    screen: File,
    camera: File?,
    quality: ExportQuality,
    items: List<StudioBatchItem>,
    scope: CoroutineScope,
    onProgress: (index: Int, fraction: Float) -> Unit,
    onFinished: (StudioBatchResult) -> Unit,
): StudioBatch {
    val batch = StudioBatch(items)
    fun run(index: Int) {
        if (batch.cancelled) return
        if (index == items.size) {
            onFinished(StudioBatchResult.Done(items.map { it.out }))
            return
        }
        val item = items[index]
        onProgress(index, 0f)
        batch.current =
            startStudioExport(
                context,
                project.reframed(item.aspect),
                screen,
                camera,
                quality,
                item.out,
                scope,
                onProgress = { onProgress(index, it) },
                onFinished = { result ->
                    when (result) {
                        is StudioExportResult.Done -> run(index + 1)
                        is StudioExportResult.Failed -> {
                            items.forEach { it.out.delete() }
                            onFinished(StudioBatchResult.Failed(result.message))
                        }
                    }
                },
            )
    }
    run(0)
    return batch
}
