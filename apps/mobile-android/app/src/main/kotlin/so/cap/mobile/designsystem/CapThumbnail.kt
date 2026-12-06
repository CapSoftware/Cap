package so.cap.mobile.designsystem

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.ceil
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.kit.UploadPhase
import so.cap.kit.UploadProgress
import so.cap.mobile.R

@Composable
fun CapThumbnail(
    cap: CapSummary,
    modifier: Modifier = Modifier,
    cornerRadius: Dp = CapTheme.thumbnailRadius,
    showsBadges: Boolean = true,
) {
    val environment = LocalCapEnvironment.current
    val upload = cap.upload
    val duration = CapFormat.duration(cap.durationSeconds)
    val showsUploadOverlay =
        upload != null && (cap.isProcessing || upload.phase == UploadPhase.ERROR)
    BoxWithConstraints(
        modifier =
            modifier.fillMaxWidth().aspectRatio(16f / 9f).clip(RoundedCornerShape(cornerRadius))
    ) {
        val widthPx = with(LocalDensity.current) { maxWidth.toPx() }
        val request =
            SafeUrl.media(cap.thumbnailUrl, environment)?.let { url ->
                RemoteImageRequest(
                    url = url,
                    cacheKey =
                        cap.thumbnailCacheKey
                            ?: "cap-thumbnail:${cap.id}:${cap.updatedAt.toEpochMilli()}",
                    maxPixelSize = thumbnailBucket(widthPx),
                )
            }
        RemoteImage(request = request, modifier = Modifier.fillMaxSize()) {
            ThumbnailPlaceholder(isProcessing = showsUploadOverlay)
        }
        if (showsBadges && duration != null && !cap.isProcessing) {
            val label = stringResource(R.string.thumbnail_duration_label, duration)
            ScrimBadge(
                text = duration,
                modifier =
                    Modifier.align(Alignment.BottomEnd).padding(8.dp).semantics {
                        contentDescription = label
                    },
            )
        }
        if (showsBadges && cap.isProtected) {
            ScrimBadge(
                text = stringResource(R.string.thumbnail_protected),
                modifier = Modifier.align(Alignment.TopStart).padding(8.dp),
                icon = R.drawable.ic_lock,
            )
        }
        if (upload != null && showsUploadOverlay) {
            UploadProgressOverlay(progress = upload)
        }
    }
}

internal fun thumbnailBucket(widthPx: Float): Int = maxOf(320, ceil(widthPx / 160f).toInt() * 160)

@Composable
fun ThumbnailPlaceholder(modifier: Modifier = Modifier, isProcessing: Boolean = false) {
    Box(
        modifier =
            modifier.background(
                Brush.linearGradient(
                    listOf(
                        CapTheme.colors.blueSoft.copy(alpha = 0.55f),
                        CapTheme.colors.blue.copy(alpha = 0.25f),
                    )
                )
            ),
        contentAlignment = Alignment.Center,
    ) {
        if (!isProcessing) {
            Icon(
                painter = painterResource(R.drawable.ic_smart_display),
                contentDescription = null,
                modifier = Modifier.size(34.dp),
                tint = Color.White.copy(alpha = 0.85f),
            )
        }
    }
}

@Composable
fun UploadProgressOverlay(progress: UploadProgress, modifier: Modifier = Modifier) {
    Box(
        modifier =
            modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.35f)).semantics(
                mergeDescendants = true
            ) {},
        contentAlignment = Alignment.Center,
    ) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (progress.phase == UploadPhase.ERROR) {
                Icon(
                    painter = painterResource(R.drawable.ic_warning),
                    contentDescription = null,
                    modifier = Modifier.size(28.dp),
                    tint = CapTheme.colors.caution,
                )
            } else {
                CircularProgressIndicator(
                    progress = { progress.fractionCompleted.toFloat() },
                    modifier = Modifier.size(36.dp),
                    color = Color.White,
                    trackColor = Color.White.copy(alpha = 0.3f),
                )
            }
            Text(
                text = progress.statusText,
                modifier = Modifier.padding(horizontal = 12.dp),
                color = Color.White,
                textAlign = TextAlign.Center,
                overflow = TextOverflow.Ellipsis,
                maxLines = 2,
                style = CapType.footnote.copy(fontWeight = FontWeight.SemiBold),
            )
        }
    }
}
