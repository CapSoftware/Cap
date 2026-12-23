package so.cap.mobile

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import java.time.Instant
import java.time.temporal.ChronoUnit
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.awaitCancellation
import so.cap.kit.AnalyticsBreakdowns
import so.cap.kit.AnalyticsCounts
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsPoint
import so.cap.kit.AnalyticsRange
import so.cap.kit.AnalyticsSnapshot
import so.cap.kit.CapApiError
import so.cap.kit.CapEnvironment
import so.cap.kit.CapSummary
import so.cap.kit.DeviceStyle
import so.cap.kit.SocialAspect
import so.cap.kit.UploadPhase
import so.cap.kit.UploadProgress
import so.cap.kit.ZoomSegment
import so.cap.mobile.app.ImageRequestInterceptor
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.app.imageHttpClient
import so.cap.mobile.app.imageLoader
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapThumbnail
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.ErrorText
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.LocalImageLoader
import so.cap.mobile.designsystem.OrganizationIcon
import so.cap.mobile.designsystem.ProviderButton
import so.cap.mobile.designsystem.ScrimBadge
import so.cap.mobile.designsystem.SkeletonBlock
import so.cap.mobile.designsystem.SkeletonText
import so.cap.mobile.designsystem.StatLabel
import so.cap.mobile.designsystem.ToastHost
import so.cap.mobile.designsystem.TonalButton
import so.cap.mobile.designsystem.shimmering
import so.cap.mobile.features.analytics.AnalyticsModel
import so.cap.mobile.features.analytics.TrendPanel
import so.cap.mobile.features.analytics.rememberTrendFormat
import so.cap.mobile.features.record.CaptureMode
import so.cap.mobile.features.screenshot.ScreenshotEditorModel
import so.cap.mobile.features.studio.ExportFormat
import so.cap.mobile.features.studio.ExportProgress
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.TimelineSelection

class GalleryActivity : ComponentActivity() {
    private val imageServer = GalleryImageServer()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val section =
            intent.getStringExtra(EXTRA_SECTION)?.let { name ->
                GallerySection.entries.firstOrNull { it.name.equals(name, ignoreCase = true) }
            }
        val theme = intent.getStringExtra(EXTRA_THEME)
        val fontScale = intent.getFloatExtra(EXTRA_FONT_SCALE, 0f)
        val environment =
            checkNotNull(CapEnvironment.parse(imageServer.origin, allowInsecureLocalhost = true))
        val images =
            imageLoader(
                this,
                imageHttpClient(ImageRequestInterceptor(environment) { emptyMap() }),
                (application as CapApplication).services.imageCache,
            )
        setContent {
            val darkTheme =
                when (theme) {
                    "dark" -> true
                    "light" -> false
                    else -> isSystemInDarkTheme()
                }
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides
                    if (fontScale > 0f) Density(density.density, fontScale) else density,
                LocalImageLoader provides images,
                LocalCapEnvironment provides environment,
            ) {
                CapTheme(darkTheme = darkTheme) {
                    SystemBarIcons()
                    if (section?.fullScreen == true) {
                        section.content(remember { ToastCenter(MainScope()) })
                    } else {
                        Gallery(
                            sections =
                                section?.let(::listOf)
                                    ?: GallerySection.entries.filterNot { it.fullScreen }
                        )
                    }
                }
            }
        }
    }

    override fun onDestroy() {
        imageServer.close()
        super.onDestroy()
    }

    companion object {
        const val EXTRA_SECTION = "section"
        const val EXTRA_THEME = "theme"
        const val EXTRA_FONT_SCALE = "fontScale"
    }
}

enum class GallerySection(
    val title: String,
    val fullScreen: Boolean = false,
    val content: @Composable (ToastCenter) -> Unit,
) {
    Foundations("Type and colour", content = { FoundationSamples() }),
    Icons("Icons", content = { IconSamples() }),
    Controls("Controls", content = { ControlSamples() }),
    Lists("Lists", content = { ListSamples() }),
    Fields("Fields", content = { FieldSamples() }),
    Floating("Menus, sheets and toasts", content = { FloatingSamples(it) }),
    Media("On media", content = { MediaSamples() }),
    Panels("Panels", content = { PanelSamples() }),
    Buttons("Buttons", content = { ButtonSamples() }),
    Text("Error text and stat label", content = { TextSamples() }),
    Badges("Badges", content = { BadgeSamples() }),
    Toasts("Toasts", content = { ToastSamples(it) }),
    Images("Avatar and organisation icon", content = { ImageSamples() }),
    Thumbnails("Thumbnails", content = { ThumbnailSamples() }),
    EmptyStates("Empty state", content = { EmptyStateSamples() }),
    Skeletons("Skeleton", content = { SkeletonSamples() }),
    Charts("Trend chart", content = { ChartSamples() }),
    KitScreen("Screen with a large title", true, { KitScreenSample() }),
    RecordStudio("Record, Studio mode", true, { RecordModeSample(CaptureMode.STUDIO) }),
    RecordScreenshot("Record, Screenshot mode", true, { RecordModeSample(CaptureMode.SCREENSHOT) }),
    StudioExport("Studio export", true, { StudioExportSample() }),
    StudioExporting(
        "Studio exporting",
        true,
        { StudioExportSample(progress = ExportProgress(listOf(null), 0, 0.62f)) },
    ),
    StudioExportAll("Studio export, all three", true, { StudioExportSample(ExportFormat.ALL) }),
    StudioExportingAll(
        "Studio exporting all three",
        true,
        {
            StudioExportSample(
                ExportFormat.ALL,
                ExportProgress(ExportFormat.ALL.aspects, 1, 0.38f),
            )
        },
    ),
    StudioDone("Studio done", true, { StudioDoneSample() }),
    StudioExportFailed(
        "Studio export failed",
        true,
        { StudioExportFailedSample() },
    ),
    StudioLink(
        "Studio link",
        true,
        { StudioLinkSample() },
    ),
    StudioLinkStopped(
        "Studio link stopped",
        true,
        { StudioLinkStoppedSample() },
    ),
    ScreenshotEditor(
        "Screenshot editor",
        true,
        { ScreenshotEditorSample(ScreenshotEditorModel.Tool.SELECT) },
    ),
    ScreenshotArrow(
        "Screenshot editor, arrow",
        true,
        { ScreenshotEditorSample(ScreenshotEditorModel.Tool.ARROW) },
    ),
    ScreenshotStyle(
        "Screenshot editor, style",
        true,
        { ScreenshotEditorSample(ScreenshotEditorModel.Tool.STYLE) },
    ),
    ScreenshotFrame(
        "Screenshot editor, phone frame",
        true,
        { ScreenshotEditorSample(ScreenshotEditorModel.Tool.STYLE, DeviceStyle(frame = true)) },
    ),
    ScreenshotStatusBar(
        "Screenshot editor, clean status bar",
        true,
        {
            ScreenshotEditorSample(
                ScreenshotEditorModel.Tool.STYLE,
                DeviceStyle(cleanStatusBar = true),
            )
        },
    ),
    ScreenshotDevice(
        "Screenshot editor, phone frame and clean status bar",
        true,
        {
            ScreenshotEditorSample(
                ScreenshotEditorModel.Tool.STYLE,
                DeviceStyle(frame = true, cleanStatusBar = true),
            )
        },
    ),
    ScreenshotShare("Screenshot share", true, { ScreenshotShareSample() }),
    StudioRoot(
        "Studio editor",
        true,
        { StudioEditorSample(null, prepare = { model -> model.seek(6.0) }) },
    ),
    StudioBackground(
        "Studio editor, background",
        true,
        { StudioEditorSample(StudioEditorModel.Tool.BACKGROUND) },
    ),
    StudioFrame(
        "Studio editor, phone frame",
        true,
        { StudioEditorSample(StudioEditorModel.Tool.BACKGROUND, DeviceStyle(frame = true)) },
    ),
    StudioStatusBar(
        "Studio editor, clean status bar",
        true,
        {
            StudioEditorSample(
                StudioEditorModel.Tool.BACKGROUND,
                DeviceStyle(cleanStatusBar = true),
            )
        },
    ),
    StudioDevice(
        "Studio editor, phone frame and clean status bar",
        true,
        {
            StudioEditorSample(
                StudioEditorModel.Tool.BACKGROUND,
                DeviceStyle(frame = true, cleanStatusBar = true),
            )
        },
    ),
    StudioReframeVertical(
        "Studio editor, 9:16",
        true,
        { ReframeSample(SocialAspect.VERTICAL) },
    ),
    StudioReframeSquare("Studio editor, 1:1", true, { ReframeSample(SocialAspect.SQUARE) }),
    StudioReframeWide("Studio editor, 16:9", true, { ReframeSample(SocialAspect.WIDE) }),
    StudioCamera(
        "Studio editor, camera",
        true,
        { StudioEditorSample(StudioEditorModel.Tool.CAMERA) },
    ),
    StudioZoom(
        "Studio editor, zoom",
        true,
        {
            val prepare: (StudioEditorModel) -> Unit = { model ->
                model.seek(6.0)
                model.addZoom()
                val index = model.selectedZoom
                if (index != null) {
                    model.change(
                        model.project.replacingZoom(
                            index,
                            model.project.zoomSegments[index].copy(amount = 2.0, x = 0.3, y = 0.25),
                        )
                    )
                    model.seek(15.0)
                    model.addZoom()
                    model.select(TimelineSelection.Zoom(index))
                }
            }
            StudioEditorSample(StudioEditorModel.Tool.ZOOM, prepare = prepare)
        },
    ),
    StudioCaptions("Studio editor, captions", true, { StudioCaptionsReadySample() }),
    StudioTranscribing(
        "Studio editor, transcribing",
        true,
        { StudioCaptionsTranscribingSample() },
    ),
    StudioCaptionsFirstTime(
        "Studio editor, first captions",
        true,
        { StudioCaptionsFirstTimeSample() },
    ),
    StudioCaptionsFetching(
        "Studio editor, fetching the speech model",
        true,
        { StudioCaptionsFetchingSample() },
    ),
    StudioTidy("Studio clean up", true, { StudioCleanupSample(fillersUnavailable = false) }),
    StudioTidySmallPhone(
        "Studio clean up on a small phone",
        true,
        { StudioCleanupSample(fillersUnavailable = true) },
    ),
    CaptionSettings(
        "Caption settings",
        true,
        { CaptionSettingsSample(SpeechModelStatus.Downloading(21_000_000, 59_721_011)) },
    ),
    CaptionSettingsReady(
        "Caption settings, installed",
        true,
        { CaptionSettingsSample(SpeechModelStatus.Ready) },
    ),
    StudioZoomAnalysing(
        "Studio editor, finding zooms",
        true,
        {
            StudioEditorSample(
                StudioEditorModel.Tool.ZOOM,
                prepare = { model ->
                    model.suggestZooms { report ->
                        report(0.42f)
                        awaitCancellation()
                    }
                },
            )
        },
    ),
    StudioZoomSuggested(
        "Studio editor, suggested zooms",
        true,
        {
            StudioEditorSample(
                StudioEditorModel.Tool.ZOOM,
                prepare = { model -> suggestSampleZooms(model) },
            )
        },
    ),
    StudioZoomSuggestion(
        "Studio editor, a suggested zoom",
        true,
        {
            StudioEditorSample(
                StudioEditorModel.Tool.ZOOM,
                prepare = { model ->
                    suggestSampleZooms(model)
                    model.select(TimelineSelection.Zoom(1))
                },
            )
        },
    ),
    StudioZoomDeleted(
        "Studio editor, a deleted suggestion",
        true,
        {
            StudioEditorSample(
                StudioEditorModel.Tool.ZOOM,
                prepare = { model ->
                    suggestSampleZooms(model)
                    model.select(TimelineSelection.Zoom(1))
                    model.deleteZoom()
                },
            )
        },
    ),
}

private fun suggestSampleZooms(model: StudioEditorModel) {
    model.change(
        model.project
            .copy(zoomSegments = listOf(ZoomSegment(6.0, 8.0, amount = 2.0, x = 0.3, y = 0.25)))
            .suggestingZooms(
                listOf(
                    ZoomSegment(11.0, 14.5, amount = 1.8, x = 0.5, y = 0.3, suggested = true),
                    ZoomSegment(20.0, 24.0, amount = 1.6, x = 0.45, y = 0.62, suggested = true),
                    ZoomSegment(31.0, 34.5, amount = 2.2, x = 0.3, y = 0.2, suggested = true),
                )
            )
    )
}

@Composable
private fun Gallery(sections: List<GallerySection>) {
    val scope = rememberCoroutineScope()
    val toasts = remember(scope) { ToastCenter(scope) }
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column(
            modifier =
                Modifier.verticalScroll(rememberScrollState())
                    .windowInsetsPadding(WindowInsets.safeDrawing)
                    .padding(CapTheme.spacing),
            verticalArrangement = Arrangement.spacedBy(24.dp),
        ) {
            for (section in sections) {
                Column(
                    modifier = Modifier.testTag(section.name),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Text(text = section.title, style = CapType.label)
                    section.content(toasts)
                }
            }
        }
        Box(contentAlignment = Alignment.TopCenter) { ToastHost(toasts) }
    }
}

@Composable
private fun ButtonSamples() {
    val wide = Modifier.fillMaxWidth()
    CapButton("Continue with email", {}, wide, icon = CapIcons.Mail)
    CapButton("Verify and sign in", {}, wide, enabled = false)
    CapButton("Saving", {}, wide, loading = true)
    CapButton("Not now", {}, wide, style = CapButtonStyle.Quiet)
    CapButton("Delete this Cap", {}, wide, style = CapButtonStyle.Destructive)
    ProviderButton(title = "Continue with Google", isLoading = false, onClick = {}) {
        Image(
            painterResource(R.drawable.ic_google),
            contentDescription = null,
            modifier = Modifier.size(18.dp),
        )
    }
    ProviderButton(title = "Continue with Google", isLoading = true, onClick = {}) {}
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        CapButton("Save", {}, size = CapButtonSize.Medium)
        CapButton("Try again", {}, style = CapButtonStyle.Quiet, size = CapButtonSize.Medium)
        CapButton("Skip", {}, style = CapButtonStyle.Plain, size = CapButtonSize.Medium)
        CapIconButton(CapIcons.Share, "Share", {})
        CapIconButton(CapIcons.Close, "Close", {}, style = CapButtonStyle.Quiet)
        CapIconButton(CapIcons.ArrowUp, "Send", {}, style = CapButtonStyle.Primary)
        CapIconButton(CapIcons.MicOff, "Muted", {}, enabled = false)
    }
}

@Composable
private fun TextSamples() {
    ErrorText("That code didn't work. Check it and try again.")
    CompositionLocalProvider(
        LocalTextStyle provides CapType.caption.copy(fontWeight = FontWeight.Medium),
        LocalContentColor provides MaterialTheme.colorScheme.onSurfaceVariant,
    ) {
        StatLabel(value = 1200, icon = CapIcons.Eye, noun = "views")
    }
}

@Composable
private fun BadgeSamples() {
    FlowRow(
        modifier =
            Modifier.background(CapTheme.colors.blue, RoundedCornerShape(CapTheme.controlRadius))
                .padding(12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        ScrimBadge(text = "12:34")
        ScrimBadge(text = "Protected", icon = CapIcons.Lock)
    }
}

@Composable
private fun ToastSamples(center: ToastCenter) {
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        TonalButton(onClick = { center.show("Link copied") }) { Text("Success") }
        TonalButton(onClick = { center.show(CapApiError.Offline) }) { Text("Error") }
        TonalButton(
            onClick = {
                center.show(
                    "Recording was too short",
                    icon = CapIcons.Eye,
                    style = Toast.Style.Info,
                )
            }
        ) {
            Text("Info")
        }
    }
}

@Composable
private fun ImageSamples() {
    val image = LocalCapEnvironment.current.url("avatar.png")
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Avatar(name = "Richie McIlroy", imageUrl = null)
        Avatar(name = "", imageUrl = null)
        Avatar(name = "Richie McIlroy", imageUrl = null, size = 56.dp)
        Avatar(name = "Richie McIlroy", imageUrl = image, size = 56.dp)
        OrganizationIcon(name = "Cap", iconUrl = null)
        OrganizationIcon(name = "Cap", iconUrl = null, size = 56.dp)
        OrganizationIcon(name = "Cap", iconUrl = image, size = 56.dp)
    }
}

@Composable
private fun ThumbnailSamples() {
    val image = LocalCapEnvironment.current.url("thumbnail.png")
    CapThumbnail(cap = sampleCap("loaded", image, durationSeconds = 754.0, isProtected = true))
    CapThumbnail(cap = sampleCap("placeholder", null, durationSeconds = 42.0))
    CapThumbnail(
        cap =
            sampleCap(
                "uploading",
                null,
                upload =
                    UploadProgress(
                        uploaded = 42.0,
                        total = 100.0,
                        phase = UploadPhase.UPLOADING,
                        processingMessage = null,
                        processingError = null,
                    ),
            )
    )
    CapThumbnail(
        cap =
            sampleCap(
                "failed",
                null,
                upload =
                    UploadProgress(
                        phase = UploadPhase.ERROR,
                        processingMessage = null,
                        processingError = null,
                    ),
            )
    )
}

@Composable
private fun EmptyStateSamples() {
    EmptyState(
        icon = CapIcons.Warning,
        title = "Couldn't load Caps",
        description = "You're offline. Check your connection and try again.",
    ) {
        CapPrimaryButton("Try again", onClick = {})
    }
    EmptyState(icon = CapIcons.Play, title = "No Caps yet")
    EmptyState(
        icon = CapIcons.Warning,
        title = "Couldn't open this link",
        description =
            "https://cap.so/s/0123456789abcdefghjkmnpqrstvwxyz0123456789abcdefghjkmnpqrstvwxyz",
    )
}

@Composable
private fun SkeletonSamples() {
    Column(
        modifier = Modifier.shimmering().semantics { contentDescription = "Loading Caps" },
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        SkeletonBlock(Modifier.fillMaxWidth().aspectRatio(16f / 9f))
        SkeletonText("A placeholder Cap title", CapType.control)
        SkeletonText("2 hours ago · 120 views", CapType.secondary)
    }
}

@Composable
private fun ChartSamples() {
    val start = Instant.parse("2026-11-01T00:00:00Z")
    @Composable
    fun sample(tag: String, range: AnalyticsRange, views: List<Int>) {
        val shown = remember {
            val points = views.mapIndexed { day, count ->
                val at = start.plus(day.toLong(), ChronoUnit.DAYS)
                AnalyticsPoint(at.toString(), views = count)
            }
            AnalyticsModel.Shown(
                range,
                AnalyticsSnapshot(
                    AnalyticsData(
                        capName = null,
                        AnalyticsCounts(views = views.sum()),
                        points,
                        AnalyticsBreakdowns(),
                    ),
                    start.plus(views.size.toLong(), ChronoUnit.DAYS),
                ),
            )
        }
        Column(Modifier.testTag(tag)) {
            TrendPanel(
                shown,
                wider = null,
                isComparing = false,
                AnalyticsMetric.VIEWS,
                rememberTrendFormat(),
                isPending = false,
                onZoom = { false },
                modifier = Modifier.height(256.dp),
            )
        }
    }
    sample("chart-empty", AnalyticsRange.WEEK, List(8) { 0 })
    sample("chart-one", AnalyticsRange.WEEK, listOf(0, 0, 0, 12, 0, 0, 0, 0))
    sample("chart-many", AnalyticsRange.MONTH, List(31) { it * 37 % 23 + it })
}

private fun sampleCap(
    id: String,
    thumbnailUrl: String?,
    durationSeconds: Double? = null,
    isProtected: Boolean = false,
    upload: UploadProgress? = null,
) =
    CapSummary(
        id = id,
        shareUrl = "https://cap.so/s/$id",
        title = "Walkthrough",
        createdAt = Instant.EPOCH,
        updatedAt = Instant.EPOCH,
        ownerId = null,
        durationSeconds = durationSeconds,
        thumbnailUrl = thumbnailUrl,
        thumbnailCacheKey = null,
        folderId = null,
        isPublic = true,
        isProtected = isProtected,
        upload = upload,
        ownedByCurrentUser = true,
    )
