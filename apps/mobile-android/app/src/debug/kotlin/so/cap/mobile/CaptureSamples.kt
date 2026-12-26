package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Typeface
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.core.graphics.createBitmap
import java.io.File
import so.cap.kit.Annotation
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.DeviceStyle
import so.cap.kit.LookKind
import so.cap.kit.MaskType
import so.cap.kit.ScreenshotLooks
import so.cap.kit.ScreenshotProject
import so.cap.kit.Screenshots
import so.cap.mobile.app.UploadJob
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.features.screenshot.ScreenshotEditorModel
import so.cap.mobile.features.screenshot.ScreenshotEditorScreen
import so.cap.mobile.features.screenshot.ScreenshotImages
import so.cap.mobile.features.screenshot.ScreenshotOutput
import so.cap.mobile.features.screenshot.Tool
import so.cap.mobile.features.screenshot.wordsSize
import so.cap.mobile.features.studio.ExportFormat
import so.cap.mobile.features.studio.ExportProgress
import so.cap.mobile.features.studio.StudioBatch
import so.cap.mobile.features.studio.exportTextMeasurer

fun sampleScreenshotBitmap(): Bitmap {
    val bitmap = createBitmap(1080, 2340)
    val canvas = android.graphics.Canvas(bitmap)
    canvas.drawColor(0xFFF7F7FA.toInt())
    val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    paint.color = 0xFF000000.toInt()
    paint.textSize = 40f
    canvas.drawText("12:07", 54f, 70f, paint)
    paint.color = 0xFF6C6C70.toInt()
    for (index in 0 until 3) {
        canvas.drawRoundRect(RectF(180f + index * 46f, 40f, 210f + index * 46f, 70f), 8f, 8f, paint)
    }
    canvas.drawRoundRect(RectF(990f, 36f, 1012f, 74f), 6f, 6f, paint)
    paint.color = 0xFF000000.toInt()
    canvas.drawText("62%", 900f, 70f, paint)
    fun card(top: Float, height: Float) {
        paint.color = 0xFFFFFFFF.toInt()
        canvas.drawRoundRect(RectF(48f, top, 1032f, top + height), 36f, 36f, paint)
    }
    paint.color = 0xFF4785FF.toInt()
    canvas.drawCircle(96f, 210f, 40f, paint)
    paint.color = 0xFF000000.toInt()
    paint.textSize = 60f
    paint.typeface = Typeface.DEFAULT_BOLD
    canvas.drawText("Launch plan", 160f, 230f, paint)
    card(320f, 260f)
    paint.textSize = 38f
    paint.typeface = Typeface.DEFAULT
    paint.color = 0xFF6C6C70.toInt()
    canvas.drawText("Signed in as sam@example.com", 96f, 400f, paint)
    paint.color = 0xFF000000.toInt()
    paint.textSize = 72f
    paint.typeface = Typeface.DEFAULT_BOLD
    canvas.drawText("2,481 sign-ups", 96f, 510f, paint)
    card(630f, 420f)
    paint.color = 0xFF4785FF.toInt()
    paint.strokeWidth = 10f
    paint.style = Paint.Style.STROKE
    val points = listOf(0.7f, 0.62f, 0.66f, 0.45f, 0.5f, 0.3f, 0.34f, 0.18f)
    for (index in 1 until points.size) {
        canvas.drawLine(
            96f + 888f * (index - 1) / (points.size - 1),
            660f + 360f * points[index - 1],
            96f + 888f * index / (points.size - 1),
            660f + 360f * points[index],
            paint,
        )
    }
    paint.style = Paint.Style.FILL
    val accents = listOf(0xFFADC9FF.toInt(), 0xFFFFD60A.toInt(), 0xFFBF5AF2.toInt())
    for (row in 0 until 7) {
        val top = 1100f + row * 170f
        card(top, 140f)
        paint.color = accents[row % 3]
        canvas.drawRoundRect(RectF(84f, top + 30f, 164f, top + 110f), 20f, 20f, paint)
        paint.color = 0xFF1C1C1E.toInt()
        canvas.drawRoundRect(RectF(200f, top + 40f, 520f + row * 40f, top + 64f), 12f, 12f, paint)
        paint.color = 0xFFC6C6C8.toInt()
        canvas.drawRoundRect(RectF(200f, top + 84f, 400f, top + 102f), 9f, 9f, paint)
    }
    return bitmap
}

fun sampleScreenshotProject(): ScreenshotProject =
    ScreenshotProject(
        id = "sample",
        width = 1080,
        height = 2340,
        insets = SampleInsets,
        barColor = SampleBarColor,
        annotations =
            listOf(
                Annotation(
                    "hidden",
                    AnnotationType.MASK,
                    240.0,
                    356.0,
                    390.0,
                    62.0,
                    maskType = MaskType.BLUR,
                ),
                Annotation(
                    "marked",
                    AnnotationType.HIGHLIGHT,
                    88.0,
                    446.0,
                    520.0,
                    80.0,
                    strokeColor = Screenshots.HIGHLIGHT_COLOR,
                ),
                Annotation(
                    "arrow",
                    AnnotationType.ARROW,
                    470.0,
                    1010.0,
                    430.0,
                    -230.0,
                    strokeColor = Screenshots.COLORS[1],
                    strokeWidth = 16.0,
                    bend = AnnotationPoint(740.0, 985.0),
                ),
                Annotation(
                    "words",
                    AnnotationType.TEXT,
                    110.0,
                    950.0,
                    350.0,
                    110.0,
                    strokeColor = Screenshots.COLORS[1],
                    strokeWidth = 14.0,
                    text = "Up 18%",
                ),
                Annotation("one", AnnotationType.STEP, 890.0, 1120.0, 100.0, 100.0),
                Annotation("two", AnnotationType.STEP, 890.0, 1290.0, 100.0, 100.0),
            ),
    )

@Composable
fun ScreenshotEditorSample(
    tool: Tool,
    look: LookKind = LookKind.PLAIN,
    cleanStatusBar: Boolean = false,
    prepare: (ScreenshotEditorModel) -> Unit = {},
) {
    val images = remember { ScreenshotImages.of(sampleScreenshotBitmap()) }
    val text = exportTextMeasurer(LocalContext.current)
    val device = sampleDevice(DeviceStyle(cleanStatusBar = cleanStatusBar))
    val model = remember {
        val project = sampleScreenshotProject()
        val background =
            ScreenshotLooks.all(project.visibleTrack, images.map.palette, device)
                .first { it.kind == look }
                .background
        ScreenshotEditorModel(
                project.copy(background = background),
                images.map,
                onChange = {},
                measureText = { mark, shown -> wordsSize(text, mark, shown) },
            )
            .also {
                it.choose(tool)
                prepare(it)
            }
    }
    ScreenshotEditorScreen(
        model,
        images,
        onClose = {},
        output = ScreenshotOutput(onCopy = {}, onShare = {}, onSave = {}, onUpload = {}),
    )
}

@Composable
fun StudioExportSample(
    format: ExportFormat = ExportFormat.ORIGINAL,
    progress: ExportProgress? = null,
    failure: String? = null,
) {
    StudioEditorSample(
        null,
        exportFailure = failure,
        prepareExport = { exports ->
            exports.open()
            exports.choose(format)
            if (progress != null) {
                exports.start { StudioBatch(emptyList()) }
                exports.progressed(progress.index, progress.fraction)
            }
        },
    )
}

@Composable
fun StudioDoneSample(upload: UploadJob? = null) {
    StudioEditorSample(
        null,
        prepareExport = { exports ->
            exports.open()
            exports.start { StudioBatch(emptyList()) }
            exports.finished(listOf(File("walkthrough.mp4")))
            exports.uploading(upload)
        },
    )
}

@Composable
fun StudioExportFailedSample() {
    StudioExportSample(failure = stringResource(R.string.export_failed_encoder))
}

@Composable
fun StudioLinkSample() {
    StudioDoneSample(remember { sampleUpload(UploadPhase.Uploading(0.42)) })
}

@Composable
fun StudioLinkStoppedSample() {
    StudioDoneSample(remember { sampleUpload(UploadPhase.Failed("The upload failed. Try again.")) })
}

fun sampleUpload(phase: UploadPhase): UploadJob =
    UploadJob("walkthrough.mp4").also {
        it.phase = phase
        if (phase !is UploadPhase.Failed && phase != UploadPhase.Preparing)
            it.shareUrl = "https://cap.so/s/sample"
    }
