package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Typeface
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import androidx.core.graphics.createBitmap
import so.cap.kit.Annotation
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.DeviceStyle
import so.cap.kit.MaskType
import so.cap.kit.Rgb
import so.cap.kit.ScreenshotProject
import so.cap.kit.Screenshots
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.CaptureMode
import so.cap.mobile.features.record.CaptureModeSwitch
import so.cap.mobile.features.record.RecordButton
import so.cap.mobile.features.record.ScreenshotDelay
import so.cap.mobile.features.record.ScreenshotModePanel
import so.cap.mobile.features.record.ShutterButton
import so.cap.mobile.features.record.StudioModePanel
import so.cap.mobile.features.screenshot.ScreenshotEditorModel
import so.cap.mobile.features.screenshot.ScreenshotEditorScreen
import so.cap.mobile.features.screenshot.ScreenshotImages
import so.cap.mobile.features.screenshot.ScreenshotShareContent
import so.cap.mobile.features.screenshot.textSize
import so.cap.mobile.features.studio.ExportFormat
import so.cap.mobile.features.studio.ExportProgress
import so.cap.mobile.features.studio.StudioBatch
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioExportContent
import so.cap.mobile.features.studio.StudioExportModel

@Composable
fun RecordModeSample(initial: CaptureMode) {
    var mode by remember { mutableStateOf(initial) }
    var camera by remember { mutableStateOf(true) }
    var microphone by remember { mutableStateOf(true) }
    var delay by remember { mutableStateOf(ScreenshotDelay.THREE) }
    CapTheme(darkTheme = true) {
        Column(
            Modifier.fillMaxSize()
                .background(Color.Black)
                .windowInsetsPadding(WindowInsets.safeDrawing),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Row(
                Modifier.fillMaxWidth().padding(start = 20.dp, end = 20.dp, top = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier.size(44.dp)
                        .clip(CircleShape)
                        .background(Color.White.copy(alpha = 0.16f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        painterResource(R.drawable.ic_close),
                        null,
                        Modifier.size(20.dp),
                        tint = Color.White,
                    )
                }
                Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                    CaptureModeSwitch(mode, compact = true, onChoose = { mode = it })
                }
                Spacer(Modifier.size(44.dp))
            }
            Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                when (mode) {
                    CaptureMode.STUDIO ->
                        StudioModePanel(
                            camera = camera,
                            microphone = microphone,
                            onToggleCamera = { camera = !camera },
                            onToggleMicrophone = { microphone = !microphone },
                            cameraPreview = { SampleCamera(it) },
                        )
                    CaptureMode.SCREENSHOT ->
                        ScreenshotModePanel(delay, { delay = it }, onImport = {})
                    CaptureMode.INSTANT -> Unit
                }
            }
            Box(Modifier.padding(bottom = 24.dp)) {
                if (mode == CaptureMode.SCREENSHOT) ShutterButton(isBusy = false, enabled = true) {}
                else RecordButton(isRecording = false, isBusy = false, enabled = true) {}
            }
        }
    }
}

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
                Annotation("a", AnnotationType.ARROW, 720.0, 1000.0, -200.0, -280.0),
                Annotation("b", AnnotationType.RECTANGLE, 70.0, 640.0, 940.0, 400.0),
                Annotation(
                    "c",
                    AnnotationType.MASK,
                    380.0,
                    360.0,
                    560.0,
                    60.0,
                    maskType = MaskType.BLUR,
                ),
                Annotation(
                    "d",
                    AnnotationType.HIGHLIGHT,
                    84.0,
                    450.0,
                    520.0,
                    80.0,
                    strokeColor = Screenshots.HIGHLIGHT_COLOR,
                ),
                Annotation(
                    "e",
                    AnnotationType.TEXT,
                    520.0,
                    1060.0,
                    0.0,
                    0.0,
                    strokeColor = Rgb(0xFF, 0x3B, 0x30),
                    strokeWidth = 12.0,
                    text = "Up 18% this week",
                ),
                Annotation(
                    "f",
                    AnnotationType.DRAW,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    strokeColor = Rgb(0x34, 0xC7, 0x59),
                    points =
                        (0..20).map {
                            AnnotationPoint(
                                150.0 + it * 22,
                                1270.0 + 18 * kotlin.math.sin(it / 2.0),
                            )
                        },
                ),
            ),
    )

@Composable
fun ScreenshotEditorSample(tool: ScreenshotEditorModel.Tool, device: DeviceStyle = DeviceStyle()) {
    val images = remember { ScreenshotImages.of(sampleScreenshotBitmap()) }
    val text = rememberTextMeasurer()
    val style = sampleDevice(device)
    val model =
        remember(tool, style) {
            val project = sampleScreenshotProject()
            ScreenshotEditorModel(
                    project.copy(background = project.background.copy(device = style)),
                    {},
                    { textSize(text, it) },
                )
                .also {
                    it.choose(tool)
                    if (tool == ScreenshotEditorModel.Tool.SELECT)
                        it.tap(AnnotationPoint(500.0, 840.0), 10.0)
                }
        }
    ScreenshotEditorScreen(model, images, onClose = {}, onDone = {})
}

@Composable
fun ScreenshotShareSample() {
    val bitmap = remember { sampleScreenshotBitmap().asImageBitmap() }
    CapTheme(darkTheme = true) {
        Box(
            Modifier.fillMaxSize().background(Color.Black),
            contentAlignment = Alignment.BottomCenter,
        ) {
            ScreenshotShareContent(
                bitmap,
                onCopy = {},
                onShare = {},
                onSave = {},
                onUpload = {},
                modifier =
                    Modifier.clip(RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp))
                        .background(Color(0xFF1C1C1E))
                        .windowInsetsPadding(WindowInsets.navigationBars)
                        .padding(top = 16.dp, bottom = 16.dp),
            )
        }
    }
}

@Composable
fun StudioExportSample(
    format: ExportFormat = ExportFormat.ORIGINAL,
    progress: ExportProgress? = null,
) {
    val scope = rememberCoroutineScope()
    val exports =
        remember(format, progress) {
            StudioExportModel(StudioEditorModel(sampleStudioProject(), scope) {}) { true }
                .apply {
                    choose(format)
                    if (progress != null) {
                        start { StudioBatch(emptyList()) }
                        progressed(progress.index, progress.fraction)
                    }
                }
        }
    CapTheme(darkTheme = true) {
        Box(Modifier.fillMaxSize().background(Color.Black)) {
            StudioEditorSample(StudioEditorModel.Tool.BACKGROUND) {
                if (format != ExportFormat.ALL) it.showReframe(format.aspects.single())
            }
            Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.5f)))
            Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.Bottom) {
                StudioExportContent(
                    exports = exports,
                    duration = "0:42",
                    onUpload = {},
                    onShare = {},
                    onSave = {},
                    modifier =
                        Modifier.clip(RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp))
                            .background(Color(0xFF1C1C1E))
                            .windowInsetsPadding(WindowInsets.navigationBars)
                            .padding(top = 16.dp, bottom = 16.dp),
                )
            }
        }
    }
}
