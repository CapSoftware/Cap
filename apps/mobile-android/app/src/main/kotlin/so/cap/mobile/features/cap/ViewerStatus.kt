package so.cap.mobile.features.cap

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.node.Ref
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.CapDetail
import so.cap.kit.SafeUrl
import so.cap.kit.UploadPhase
import so.cap.kit.UploadProgress
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.SkeletonBlock
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.openInBrowser

/** What covers the poster while there is no video to play. */
@Composable
internal fun StageStatus(
    model: CapDetailModel,
    detail: CapDetail?,
    posterFailed: Boolean,
    words: () -> Float,
) {
    val upload = detail?.cap?.upload
    val last = remember(model) { Ref<UploadProgress>() }
    if (upload != null && detail.cap.isProcessing) last.value = upload
    when {
        model.isOutOfReach ->
            StageNotice(
                CapIcons.Offline,
                stringResource(
                    if (model.leaving?.isWaiting == true) R.string.library_waiting_for_network
                    else R.string.viewer_offline
                ),
            )
        detail == null -> Waiting(Modifier.size(48.dp))
        detail.viewer.overShareLimit ->
            StageMessage(
                stringResource(
                    if (model.isOwner) R.string.cap_over_share_limit_owner
                    else R.string.cap_over_share_limit
                )
            )
        detail.viewer.isScreenshot -> if (posterFailed) OpenScreenshot(detail)
        upload?.phase == UploadPhase.ERROR ->
            StageMessage(
                stringResource(R.string.viewer_upload_failed),
                stringResource(R.string.viewer_upload_failed_message),
            )
        upload != null && detail.cap.isProcessing -> UploadStatus(upload, words)
        model.playbackFailed -> {
            val scope = rememberCoroutineScope()
            var retrying by remember { mutableStateOf(false) }
            StageMessage(stringResource(R.string.cap_playback_failed)) {
                CapButton(
                    stringResource(R.string.home_try_again),
                    onClick = {
                        scope.launch {
                            retrying = true
                            try {
                                model.refresh().join()
                            } finally {
                                retrying = false
                            }
                        }
                    },
                    size = CapButtonSize.Medium,
                    loading = retrying,
                )
            }
        }
        else -> {
            val applied = last.value.takeIf { model.held != null }
            // Done on the server, and still to come on this screen.
            if (applied != null) UploadStatus(applied, words) else Waiting(Modifier.size(48.dp))
        }
    }
}

/** Darkest in the middle, where words can lie on the video's own. */
private val StageShade =
    Brush.verticalGradient(
        0f to Color.Black.copy(alpha = 0.76f),
        0.3f to Color.Black.copy(alpha = 0.93f),
        0.7f to Color.Black.copy(alpha = 0.93f),
        1f to Color.Black.copy(alpha = 0.76f),
    )

@Composable
internal fun StageMessage(
    title: String,
    message: String? = null,
    action: (@Composable () -> Unit)? = null,
) {
    Column(
        Modifier.fillMaxSize()
            .background(StageShade)
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 28.dp, vertical = 16.dp)
            .semantics { liveRegion = LiveRegionMode.Polite },
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterVertically),
    ) {
        Text(
            title,
            modifier = Modifier.widthIn(max = 420.dp),
            color = Color.White,
            style = CapType.rowTitle,
            textAlign = TextAlign.Center,
        )
        if (message != null) {
            Text(
                message,
                modifier = Modifier.widthIn(max = 420.dp),
                color = Color.White.copy(alpha = 0.8f),
                style = CapType.secondary.copy(lineBreak = LineBreak.Heading),
                textAlign = TextAlign.Center,
            )
        }
        if (action != null) Box(Modifier.padding(top = 8.dp)) { action() }
    }
}

@Composable
private fun StageNotice(@DrawableRes icon: Int, text: String) {
    Column(
        Modifier.fillMaxSize().background(StageShade).padding(24.dp).semantics(
            mergeDescendants = true
        ) {},
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterVertically),
    ) {
        Icon(painterResource(icon), contentDescription = null, tint = Color.White)
        Text(text, color = Color.White, style = CapType.control, textAlign = TextAlign.Center)
    }
}

@Composable
private fun UploadStatus(upload: UploadProgress, words: () -> Float) {
    val done by
        animateFloatAsState(
            upload.fractionCompleted.toFloat(),
            CapMotion.gentle(),
            label = "upload",
        )
    val counts = upload.fractionCompleted > 0
    val counted by animateFloatAsState(if (counts) 1f else 0f, CapMotion.fade(), label = "counted")
    Box(Modifier.fillMaxSize().background(StageShade)) {
        Column(
            Modifier.align(Alignment.Center)
                .graphicsLayer { alpha = words() }
                .padding(horizontal = 20.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            // It has its room from the start, so the words stay where they are when it comes.
            Text(
                "${(upload.fractionCompleted * 100).roundToInt()}%",
                Modifier.graphicsLayer { alpha = counted }
                    .then(if (counts) Modifier else Modifier.clearAndSetSemantics {}),
                color = Color.White,
                style = CapType.metric.monospacedDigit(),
            )
            Text(
                upload.statusText,
                color = Color.White,
                style = CapType.control,
                textAlign = TextAlign.Center,
            )
            Text(
                stringResource(R.string.viewer_processing_message),
                color = Color.White.copy(alpha = 0.8f),
                style = CapType.secondary.copy(lineBreak = LineBreak.Heading),
                textAlign = TextAlign.Center,
            )
        }
        Box(
            Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(3.dp).drawBehind {
                drawRect(Color.White.copy(alpha = 0.24f))
                drawRect(Color.White, size = Size(size.width * done, size.height))
            }
        )
    }
}

@Composable
private fun OpenScreenshot(detail: CapDetail) {
    val context = LocalContext.current
    val url = SafeUrl.web(detail.cap.shareUrl)
    StageMessage(stringResource(R.string.cap_load_failed)) {
        if (url != null) {
            CapButton(
                stringResource(R.string.cap_open_in_browser),
                onClick = { openInBrowser(context, url) },
                size = CapButtonSize.Medium,
            )
        }
    }
}

/** The empty frame where the video would be, so a page that can't play keeps the page's shape. */
@Composable
internal fun ProblemFrame(@DrawableRes icon: Int, missing: Boolean) {
    val line = CapTheme.colors.viewerFocus.copy(alpha = 0.4f)
    Box(
        Modifier.fillMaxSize().padding(horizontal = 20.dp, vertical = 12.dp).drawBehind {
            drawRoundRect(
                line,
                topLeft = Offset.Zero,
                size = size,
                cornerRadius = CornerRadius(16.dp.toPx()),
                style =
                    Stroke(
                        1.5.dp.toPx(),
                        pathEffect =
                            if (missing)
                                PathEffect.dashPathEffect(floatArrayOf(8.dp.toPx(), 7.dp.toPx()))
                            else null,
                    ),
            )
        },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            modifier = Modifier.size(32.dp),
            tint = CapTheme.colors.viewerFocus,
        )
    }
}

internal data class Problem(
    @get:DrawableRes val icon: Int,
    val title: String,
    val message: String,
    val isMissing: Boolean = false,
    val opensInBrowser: Boolean = false,
    val comesBack: Boolean = false,
)

@Composable
internal fun problemFor(model: CapDetailModel): Problem? =
    when (val content = model.content) {
        CapDetailModel.Content.Restricted ->
            Problem(
                CapIcons.Lock,
                stringResource(R.string.cap_restricted_title),
                stringResource(R.string.cap_restricted_message),
                opensInBrowser = true,
            )
        is CapDetailModel.Content.Unavailable ->
            when (content.error) {
                CapApiError.NotFound ->
                    Problem(
                        CapIcons.PlayOff,
                        stringResource(R.string.cap_not_found_title),
                        stringResource(R.string.cap_not_found_message),
                        isMissing = true,
                        opensInBrowser = true,
                    )
                CapApiError.Offline ->
                    Problem(
                        CapIcons.Offline,
                        stringResource(R.string.viewer_offline),
                        stringResource(
                            if (model.leaving?.isWaiting == true) R.string.after_offline
                            else R.string.viewer_offline_message
                        ),
                        comesBack = model.leaving?.isWaiting == true,
                    )
                else ->
                    Problem(
                        CapIcons.Warning,
                        stringResource(R.string.cap_load_failed),
                        content.error.description,
                    )
            }
        else -> null
    }

@Composable
internal fun ProblemDetails(model: CapDetailModel, problem: Problem, onBack: () -> Unit) {
    val context = LocalContext.current
    val url = LocalCapEnvironment.current.shareUrl(model.id)
    Column(
        Modifier.fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(start = MARGIN, end = MARGIN, top = FEED_TOP, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(
            if (model.isOutOfReach) model.knownCap?.title.orEmpty() else problem.title,
            modifier = Modifier.semantics { heading() },
            color = CapTheme.colors.onCanvas,
            style = CapType.panelHeading,
        )
        Text(
            problem.message,
            modifier = Modifier.widthIn(max = 440.dp),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.bodyText,
        )
        Column(
            Modifier.padding(top = 14.dp).widthIn(max = 440.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (problem.opensInBrowser) {
                CapButton(
                    stringResource(R.string.cap_open_in_browser),
                    onClick = { openInBrowser(context, url) },
                    modifier = Modifier.fillMaxWidth(),
                )
                CapButton(
                    stringResource(R.string.viewer_leave),
                    onClick = onBack,
                    modifier = Modifier.fillMaxWidth(),
                    style = CapButtonStyle.Plain,
                )
            } else if (!problem.comesBack) {
                CapButton(
                    stringResource(R.string.home_try_again),
                    onClick = { model.retry() },
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }
    }
}

@Composable
internal fun RetryWhenOnline(model: CapDetailModel) {
    LaunchedEffect(model) {
        snapshotFlow { model.hasNetwork }
            .drop(1)
            .collect { online -> if (online && model.isOffline) model.retry() }
    }
}

/** How far this phone is with sending a Cap whose page is already open. */
@Composable
internal fun LeavingLine(model: CapDetailModel, modifier: Modifier = Modifier) {
    val leaving = model.leaving?.takeIf { model.detail != null } ?: return
    val failure = leaving.failure
    Text(
        when {
            failure != null -> stringResource(R.string.library_upload_failed, failure)
            leaving.isWaiting -> stringResource(R.string.library_waiting_for_network)
            else ->
                stringResource(
                    R.string.viewer_uploading_percent,
                    (leaving.fraction * 100).toInt(),
                )
        },
        modifier = modifier,
        color = Color.White.copy(alpha = 0.8f),
        style = CapType.secondary.monospacedDigit(),
        textAlign = TextAlign.Center,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
    )
}

@Composable
internal fun LoadingDetails(title: String?) {
    val loading = stringResource(R.string.cap_loading)
    Column(
        Modifier.semantics { contentDescription = loading }
            .fillMaxWidth()
            .padding(horizontal = MARGIN, vertical = FEED_TOP)
    ) {
        if (title != null) {
            CapTitle(title)
        } else {
            SkeletonBlock(Modifier.padding(vertical = 3.dp).width(240.dp).height(26.dp))
        }
        SkeletonBlock(Modifier.padding(top = 7.dp).width(160.dp).height(14.dp))
        repeat(3) { row ->
            SkeletonBlock(
                Modifier.padding(top = if (row == 0) 38.dp else 16.dp)
                    .fillMaxWidth(1f - row * 0.18f)
                    .height(14.dp)
            )
        }
    }
}
