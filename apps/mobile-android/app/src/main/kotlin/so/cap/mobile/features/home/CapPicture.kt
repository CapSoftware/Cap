package so.cap.mobile.features.home

import androidx.compose.animation.EnterExitState
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlin.math.cos
import kotlin.math.sin
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.kit.UploadPhase
import so.cap.mobile.R
import so.cap.mobile.app.OutgoingCap
import so.cap.mobile.app.UploadJob
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.LocalCapSharedVisibility
import so.cap.mobile.designsystem.RemoteImage
import so.cap.mobile.designsystem.RemoteImageRequest
import so.cap.mobile.designsystem.monospacedDigit

@Immutable
internal data class CapProgress(val fraction: Float?, val failed: Boolean = false) {
    companion object {
        fun of(cap: CapSummary, job: UploadJob?, outgoing: OutgoingCap? = null): CapProgress? {
            val sending = (job?.phase as? so.cap.mobile.app.UploadPhase.Uploading)?.fraction
            val upload = cap.upload
            return when {
                outgoing?.failure != null -> CapProgress(fraction = null, failed = true)
                outgoing?.isWaiting == true -> null
                outgoing != null -> CapProgress(outgoing.fraction.toFloat())
                sending != null -> CapProgress(sending.toFloat())
                upload == null -> null
                upload.phase == UploadPhase.ERROR -> CapProgress(fraction = null, failed = true)
                cap.isProcessing -> CapProgress(upload.fractionCompleted.toFloat())
                else -> null
            }
        }
    }
}

@Composable
internal fun CapPicture(
    cap: CapSummary,
    pixels: Int,
    modifier: Modifier = Modifier,
    progress: CapProgress? = null,
    showsLabels: Boolean = true,
    labels: Modifier = Modifier,
    ownFrame: ImageBitmap? = null,
    onMissing: () -> Unit = {},
) {
    val environment = LocalCapEnvironment.current
    val request =
        remember(cap.thumbnailUrl, cap.thumbnailCacheKey, cap.updatedAt, pixels, environment) {
            SafeUrl.media(cap.thumbnailUrl, environment)?.let { url ->
                RemoteImageRequest(
                    url = url,
                    cacheKey =
                        cap.thumbnailCacheKey
                            ?: "cap-thumbnail:${cap.id}:${cap.updatedAt.toEpochMilli()}",
                    maxPixelSize = pixels,
                )
            }
        }
    var isMissing by remember(request) { mutableStateOf(request == null) }
    val isBlank = isMissing && ownFrame == null
    Box(modifier.clip(PictureShape)) {
        RemoteImage(
            request,
            Modifier.fillMaxSize().pictureProgress(progress.takeUnless { isBlank }),
            onError = {
                isMissing = true
                onMissing()
            },
        ) {
            if (ownFrame == null) {
                BlankPicture(showsDial = isMissing, progress = progress)
            } else {
                Image(ownFrame, contentDescription = null, contentScale = ContentScale.Crop)
            }
        }
        Box(Modifier.matchParentSize().border(1.dp, pictureEdge(), PictureShape))
        if (showsLabels) PictureLabels(cap, progress, labels.align(Alignment.BottomEnd))
    }
}

// Many recordings are a white page, which has no edge of its own on the white canvas.
@Composable
internal fun pictureEdge() =
    if (CapTheme.isDark) Color.White.copy(alpha = 0.1f) else Color.Black.copy(alpha = 0.08f)

internal val PictureShape = RoundedCornerShape(CapTheme.thumbnailRadius)

// A folder's pictures have no words on them. They come once the picture is in its place on the
// page.
@Composable
internal fun Modifier.showsOnceLanded(): Modifier {
    val page = LocalCapSharedVisibility.current?.transition ?: return this
    val shown by
        page.animateFloat({ tween(LABEL_MILLIS, LANDS_AFTER_MILLIS) }, label = "labels") {
            if (it == EnterExitState.PreEnter) 0f else 1f
        }
    return graphicsLayer { alpha = shown }
}

@Composable
private fun PictureLabels(cap: CapSummary, progress: CapProgress?, modifier: Modifier) {
    val duration = CapFormat.duration(cap.durationSeconds)
    val text =
        when {
            progress?.failed == true -> null
            progress?.fraction != null -> CapFormat.percentage(progress.fraction.toDouble())
            else -> duration
        }
    val failed = progress?.failed == true
    if (text == null && !failed) return
    val label =
        if (progress == null && duration != null) {
            stringResource(R.string.thumbnail_duration_label, duration)
        } else {
            text
        }
    PictureLabel(text, modifier, spoken = label) {
        if (failed) {
            Icon(
                painterResource(CapIcons.Warning),
                contentDescription = null,
                modifier = Modifier.size(16.dp),
                tint = Color.White,
            )
        }
    }
}

@Composable
internal fun PictureLabel(
    text: String?,
    modifier: Modifier = Modifier,
    spoken: String? = text,
    icon: @Composable () -> Unit = {},
) {
    Row(
        modifier =
            modifier
                .padding(8.dp)
                .background(LabelScrim, RoundedCornerShape(6.dp))
                .padding(horizontal = 6.dp, vertical = 2.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        icon()
        if (text != null) {
            Text(
                text,
                modifier = Modifier.semantics { if (spoken != null) contentDescription = spoken },
                color = Color.White,
                style = CapType.label.monospacedDigit(),
            )
        }
    }
}

// A line along the lower edge. White under the blue, so that it shows on any picture.
@Composable
internal fun Modifier.pictureProgress(progress: CapProgress?): Modifier {
    val shown by shownFraction(progress)
    if (progress == null || progress.failed) return this
    val done = CapTheme.colors.blue
    return drawWithContent {
        drawContent()
        val line = 4.dp.toPx()
        val top = Offset(0f, size.height - line)
        drawRect(Color.White.copy(alpha = 0.8f), top, Size(size.width, line))
        drawRect(done, top, Size(size.width * shown, line))
    }
}

@Composable
private fun shownFraction(progress: CapProgress?) =
    animateFloatAsState(
        targetValue = progress?.fraction?.coerceIn(0f, 1f) ?: 1f,
        animationSpec = CapMotion.gentle(),
    )

// With no picture to uncover, the minutes of the dial fill instead.
@Composable
internal fun BlankPicture(
    modifier: Modifier = Modifier,
    showsDial: Boolean = true,
    progress: CapProgress? = null,
) {
    val ink = CapTheme.colors.mutedControl
    val done = CapTheme.colors.blue
    val shown by shownFraction(progress)
    Box(
        modifier
            .background(CapTheme.colors.panel)
            .then(
                if (showsDial) {
                    Modifier.drawBehind {
                        val filled = if (progress?.fraction == null) 0f else shown * 60
                        drawMinuteDial(center, radius = size.minDimension * 0.3f) { minute ->
                            if (minute < filled) done else ink
                        }
                    }
                } else {
                    Modifier
                }
            )
    )
}

internal fun DrawScope.drawMinuteDial(
    center: Offset,
    radius: Float,
    minutes: Int = 60,
    color: (minute: Int) -> Color,
) {
    val stroke = 1.5.dp.toPx().coerceAtMost(radius / 12)
    repeat(minutes) { minute ->
        val angle = 2 * Math.PI * minute / minutes - Math.PI / 2
        val length = if (minute % 5 == 0) radius * 0.2f else radius * 0.1f
        val x = cos(angle).toFloat()
        val y = sin(angle).toFloat()
        drawLine(
            color = color(minute),
            start = center + Offset(x * (radius - length), y * (radius - length)),
            end = center + Offset(x * radius, y * radius),
            strokeWidth = stroke,
            cap = StrokeCap.Round,
        )
    }
}

private const val LANDS_AFTER_MILLIS = 260
private const val LABEL_MILLIS = 120
private val LabelScrim = Color(0xFF05070B).copy(alpha = 0.72f)
