package so.cap.mobile

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.flow.asFlow
import so.cap.kit.AspectRatio
import so.cap.kit.CaptionSettings
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack
import so.cap.kit.DeviceFinish
import so.cap.kit.DeviceStyle
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.ExportSize
import so.cap.kit.InsetRect
import so.cap.kit.InsetSpan
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.SocialAspect
import so.cap.kit.SpeechAnalysis
import so.cap.kit.SpeechCatalogue
import so.cap.kit.SpokenWord
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.Transcript
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.settings.CaptionSettingsContent
import so.cap.mobile.features.studio.CaptionsActions
import so.cap.mobile.features.studio.CaptionsRow
import so.cap.mobile.features.studio.CaptionsState
import so.cap.mobile.features.studio.Connection
import so.cap.mobile.features.studio.ExportActions
import so.cap.mobile.features.studio.ExportQuality
import so.cap.mobile.features.studio.StageCaptions
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioEditorScreen
import so.cap.mobile.features.studio.StudioExportModel
import so.cap.mobile.features.studio.StudioExportSheet
import so.cap.mobile.features.studio.StudioPicture
import so.cap.mobile.features.studio.StudioSlots
import so.cap.mobile.features.studio.StudioSpeech
import so.cap.mobile.features.studio.StudioStills
import so.cap.mobile.features.studio.StudioTimeline
import so.cap.mobile.features.studio.WordsModel
import so.cap.mobile.features.studio.WordsPanel

fun sampleStudioProject(): StudioProject =
    StudioProject(
        id = "sample",
        title = "Studio Recording",
        createdAt = 0,
        recording =
            StudioRecording(
                duration = 42.0,
                screen = StudioTrack(1080, 2340),
                camera = StudioTrack(720, 1280),
                microphone = true,
                insets = listOf(InsetSpan(0.0, SampleInsets, SampleBarColor)),
            ),
        clips = listOf(EditRange(0.0, 18.0), EditRange(18.0, 32.0), EditRange(32.0, 42.0)),
        aspectRatio = AspectRatio.VERTICAL,
    )

val SampleInsets = ScreenInsets(1080, 2340, 110, listOf(InsetRect(510, 25, 570, 85)))
val SampleBarColor = Rgb(0xF7, 0xF7, 0xFA)

@Composable
fun sampleDevice(device: DeviceStyle): DeviceStyle =
    device.copy(
        finish =
            if (MaterialTheme.colorScheme.surface.luminance() < 0.5f) DeviceFinish.DARK
            else DeviceFinish.LIGHT
    )

@Composable
fun StudioEditorSample(
    tool: StudioEditorModel.Tool?,
    device: DeviceStyle = DeviceStyle(),
    captions: StageCaptions? = null,
    captionsTray: @Composable (StudioEditorModel, Modifier) -> Unit = { _, _ -> },
    words: @Composable (StudioEditorModel, Modifier) -> Unit = { model, modifier ->
        SampleWords(model, modifier)
    },
    exportFailure: String? = null,
    prepareExport: (StudioExportModel) -> Unit = {},
    prepare: (StudioEditorModel) -> Unit = {},
) {
    // The editor is navy in either theme, and the app draws its bar icons to match.
    SystemBarIcons(darkStatusBar = true, darkNavigationBar = true)
    val scope = rememberCoroutineScope()
    val style = sampleDevice(device)
    val model =
        remember(tool, style) {
            val project = sampleStudioProject()
            StudioEditorModel(
                    project.copy(background = project.background.copy(device = style)),
                    scope,
                ) {}
                .also {
                    if (tool != null) it.choose(tool)
                    prepare(it)
                }
        }
    val exports = remember(model) { StudioExportModel(model, ::sampleSize).also(prepareExport) }
    var stills by remember { mutableStateOf(StudioStills.NONE) }
    val screen = rememberGraphicsLayer()
    val camera = rememberGraphicsLayer()
    LaunchedEffect(Unit) {
        while (screen.size == IntSize.Zero || camera.size == IntSize.Zero) withFrameNanos {}
        stills = StudioStills.of(screen.toImageBitmap(), camera.toImageBitmap())
    }
    StudioEditorScreen(
        model = model,
        export = exports,
        picture =
            StudioPicture(
                screen = { SampleScreen(it.recordedBy(screen)) },
                camera = { SampleCamera(it.recordedBy(camera)) },
                captions = captions,
                stills = stills,
                frameAt = remember(stills) { { listOfNotNull(stills.screen).asFlow() } },
            ),
        slots =
            StudioSlots(
                timeline = { StudioTimeline(model, it, interactive = !exports.isOpen) },
                words = { words(model, it) },
                captions = { captionsTray(model, it) },
                export = { modifier ->
                    StudioExportSheet(
                        model,
                        exports,
                        stills,
                        ExportActions({}, {}, {}, {}, {}),
                        modifier,
                        exportFailure,
                    )
                },
            ),
        onClose = {},
        onSuggestZooms = {},
        onExport = exports::open,
    )
}

private fun Modifier.recordedBy(layer: GraphicsLayer): Modifier = drawWithContent {
    layer.record { this@drawWithContent.drawContent() }
    drawLayer(layer)
}

@Composable
fun ReframeSample(aspect: SocialAspect) {
    StudioEditorSample(StudioEditorModel.Tool.CAMERA, DeviceStyle(frame = true)) {
        it.showReframe(aspect)
    }
}

@Composable
fun SampleCamera(modifier: Modifier) {
    Box(
        modifier.background(
            Brush.linearGradient(listOf(Color(0xFFF6C28B), Color(0xFFD9825B), Color(0xFF7A4B3A)))
        ),
        contentAlignment = Alignment.BottomCenter,
    ) {
        Icon(
            painterResource(CapIcons.Person),
            contentDescription = null,
            tint = Color(0xFF3B2A22),
            modifier = Modifier.fillMaxSize(0.9f),
        )
    }
}

@Composable
fun SampleScreen(modifier: Modifier) {
    BoxWithConstraints(modifier.background(Color(0xFFF7F7FA)).clipToBounds()) {
        val scale = maxWidth / SAMPLE_WIDTH
        Box(
            Modifier.requiredSize(SAMPLE_WIDTH, SAMPLE_WIDTH * 2340f / 1080f).graphicsLayer {
                scaleX = scale
                scaleY = scale
            }
        ) {
            SampleApp(Modifier.fillMaxSize())
            CapturedStatusBar()
        }
    }
}

@Composable
private fun CapturedStatusBar() {
    Row(
        Modifier.fillMaxWidth().height(SAMPLE_WIDTH * 110f / 1080f).padding(horizontal = 18.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text("12:07", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = Color.Black)
        repeat(3) {
            Box(
                Modifier.padding(start = 6.dp)
                    .size(10.dp)
                    .clip(RoundedCornerShape(3.dp))
                    .background(Color(0xFF6C6C70))
            )
        }
        Spacer(Modifier.weight(1f))
        Text("62%", fontSize = 12.sp, color = Color.Black)
        Box(
            Modifier.padding(start = 4.dp)
                .size(width = 7.dp, height = 12.dp)
                .clip(RoundedCornerShape(2.dp))
                .background(Color(0xFF6C6C70))
        )
    }
}

private suspend fun sampleSize(aspect: SocialAspect?, quality: ExportQuality): ExportSize =
    ExportSize(if (quality == ExportQuality.HD) 11_000_000 else 24_000_000, exact = false)

private val SAMPLE_WIDTH = 360.dp

@Composable
private fun SampleApp(modifier: Modifier) {
    Column(
        modifier.background(Color(0xFFF7F7FA)).padding(horizontal = 16.dp, vertical = 40.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(26.dp).clip(CircleShape).background(Color(0xFF4785FF)))
            Spacer(Modifier.size(8.dp))
            Text("Launch plan", fontSize = 15.sp, fontWeight = FontWeight.Bold, color = Color.Black)
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            StatCard("Sign-ups", "2,481", Color(0xFF34C759), Modifier.weight(1f))
            StatCard("Churn", "1.2%", Color(0xFFFF9500), Modifier.weight(1f))
        }
        Box(
            Modifier.fillMaxWidth()
                .height(90.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(Color.White)
                .padding(10.dp)
        ) {
            Canvas(Modifier.fillMaxSize()) {
                val points = listOf(0.7f, 0.62f, 0.66f, 0.45f, 0.5f, 0.3f, 0.34f, 0.18f)
                val path = Path()
                points.forEachIndexed { index, y ->
                    val offset = Offset(size.width * index / (points.size - 1), size.height * y)
                    if (index == 0) path.moveTo(offset.x, offset.y)
                    else path.lineTo(offset.x, offset.y)
                }
                drawPath(path, Color(0xFF4785FF), style = Stroke(3.dp.toPx()))
            }
        }
        repeat(8) { index ->
            Row(
                Modifier.fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(Color.White)
                    .padding(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier.size(30.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(
                            listOf(Color(0xFFADC9FF), Color(0xFFFFD60A), Color(0xFFBF5AF2))[
                                index % 3]
                        )
                )
                Column(Modifier.padding(start = 10.dp)) {
                    Box(
                        Modifier.size(width = (90 + index * 14).dp, height = 8.dp)
                            .clip(CircleShape)
                            .background(Color(0xFF1C1C1E))
                    )
                    Spacer(Modifier.size(6.dp))
                    Box(
                        Modifier.size(width = 64.dp, height = 6.dp)
                            .clip(CircleShape)
                            .background(Color(0xFFC6C6C8))
                    )
                }
            }
        }
    }
}

@Composable
private fun StatCard(title: String, value: String, accent: Color, modifier: Modifier) {
    Column(
        modifier.clip(RoundedCornerShape(12.dp)).background(Color.White).padding(10.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Text(title, fontSize = 11.sp, color = Color(0xFF6C6C70))
        Text(value, fontSize = 18.sp, fontWeight = FontWeight.Bold, color = Color.Black)
        Box(Modifier.size(width = 36.dp, height = 4.dp).clip(CircleShape).background(accent))
    }
}

private val sampleWords =
    listOf(
        SpokenWord("So", 2.0, 2.2, 0.95),
        SpokenWord("the", 2.2, 2.4, 0.95),
        SpokenWord("basket", 2.4, 2.8, 0.95),
        SpokenWord("loads", 2.8, 3.1, 0.95),
        SpokenWord("fine.", 3.1, 3.4, 0.95),
        SpokenWord("Then", 6.0, 6.2, 0.95),
        SpokenWord("I", 6.2, 6.3, 0.95),
        SpokenWord("tap", 6.3, 6.5, 0.95),
        SpokenWord("pay", 6.5, 6.8, 0.95),
        SpokenWord("and", 6.8, 7.0, 0.95),
        SpokenWord("the", 7.0, 7.1, 0.95),
        SpokenWord("button", 7.1, 7.4, 0.95),
        SpokenWord("stops", 7.4, 7.7, 0.95),
        SpokenWord("responding.", 7.7, 8.3, 0.95),
        SpokenWord("Nothing", 11.0, 11.3, 0.95),
        SpokenWord("in", 11.3, 11.4, 0.95),
        SpokenWord("the", 11.4, 11.5, 0.95),
        SpokenWord("log", 11.5, 11.8, 0.95),
        SpokenWord("either.", 11.8, 12.2, 0.95),
    )

private val sampleTranscript =
    Transcript("whisper.cpp", "base.en-q5_1", "en", sampleWords, aligned = true)

@Composable
fun StudioCaptionsSample(
    state: StudioSpeech.State,
    transcript: Transcript?,
    speechModel: SpeechModelStatus = SpeechModelStatus.Ready,
    isFetching: Boolean = false,
) {
    StudioEditorSample(
        StudioEditorModel.Tool.CAPTIONS,
        captions =
            transcript?.let {
                StageCaptions(
                    CaptionTrack(it.words, EditTimeline(42.0)),
                    CaptionSettings(enabled = true),
                ) {
                    7.2
                }
            },
        captionsTray = { model, modifier ->
            CaptionsRow(
                model,
                CaptionsState(
                    transcript?.words,
                    state,
                    speechModel,
                    SpeechCatalogue.BASE_EN.bytes,
                    isFetching,
                ),
                CaptionsActions({}, {}, {}),
                modifier,
            )
        },
        prepare = {
            it.seek(7.2)
            if (transcript != null) {
                it.change(
                    it.project.copy(
                        captions = CaptionSettings(enabled = true, style = CaptionStyle.CLEAN)
                    )
                )
            }
        },
    )
}

@Composable
fun StudioCaptionsTranscribingSample() =
    StudioCaptionsSample(StudioSpeech.State.Transcribing(40, 75), null)

@Composable
fun StudioCaptionsReadySample() = StudioCaptionsSample(StudioSpeech.State.Idle, sampleTranscript)

@Composable
fun StudioCaptionsFirstTimeSample() =
    StudioCaptionsSample(StudioSpeech.State.Idle, null, SpeechModelStatus.Absent)

@Composable
fun StudioCaptionsFetchingSample() =
    StudioCaptionsSample(
        StudioSpeech.State.Idle,
        null,
        SpeechModelStatus.Downloading(12_000_000, 42_000_000),
        isFetching = true,
    )

private val sampleSpeech =
    SpeechAnalysis(
        silences = listOf(EditRange(3.5, 5.9), EditRange(8.4, 10.9)),
        speech = listOf(EditRange(0.4, 3.4), EditRange(6.0, 8.3), EditRange(11.0, 12.2)),
        transcript = sampleTranscript,
    )

@Composable
private fun SampleWords(
    model: StudioEditorModel,
    modifier: Modifier,
    modelStatus: SpeechModelStatus = SpeechModelStatus.Ready,
    analysis: SpeechAnalysis = sampleSpeech,
) {
    WordsPanel(
        words = remember(model) { WordsModel(model) },
        editor = model,
        analysis = analysis,
        state = StudioSpeech.State.Idle,
        modelStatus = modelStatus,
        modelBytes = SpeechCatalogue.BASE_EN.bytes,
        connection = Connection.FREE,
        onShowWords = {},
        onUseMobileData = {},
        onTryAgain = {},
        onDone = model::closePanel,
        modifier = modifier,
    )
}

@Composable
fun StudioWordsSample(
    modelStatus: SpeechModelStatus = SpeechModelStatus.Ready,
    analysis: SpeechAnalysis = sampleSpeech,
) {
    StudioEditorSample(
        StudioEditorModel.Tool.WORDS,
        words = { model, modifier -> SampleWords(model, modifier, modelStatus, analysis) },
        prepare = { it.seek(6.4) },
    )
}

@Composable
fun StudioWordsUnreadSample(modelStatus: SpeechModelStatus = SpeechModelStatus.Absent) =
    StudioWordsSample(
        modelStatus = modelStatus,
        analysis = sampleSpeech.copy(transcript = null, heardUntil = 0.0),
    )

@Composable
fun StudioWordsSilentSample() =
    StudioWordsSample(
        analysis = SpeechAnalysis(silences = listOf(EditRange(0.0, 42.0)), heardUntil = 0.0)
    )

@Composable
fun CaptionSettingsSample(status: SpeechModelStatus) {
    CaptionSettingsContent(
        status = status,
        mobileData = false,
        size = SpeechCatalogue.BASE_EN.bytes,
        onDownload = {},
        onCancel = {},
        onDelete = {},
        onMobileData = {},
        onBack = {},
    )
}
