package so.cap.mobile.features.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.kit.UploadPhase
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.RemoteImage
import so.cap.mobile.designsystem.RemoteImageRequest
import so.cap.mobile.designsystem.ThumbnailPlaceholder
import so.cap.mobile.designsystem.capShared
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.thumbnailBucket
import so.cap.mobile.features.cap.preloadsCap

@Composable
fun CapRow(
    cap: CapSummary,
    userId: String,
    onClick: () -> Unit,
    onAction: (CapAction) -> Unit,
    modifier: Modifier = Modifier,
    isSelected: Boolean = false,
) {
    val owned = cap.isOwned(userId)
    val title = cap.title.ifEmpty { stringResource(R.string.cap_untitled) }
    val upload = cap.upload
    val progress = upload?.takeIf { cap.isProcessing }?.fractionCompleted
    val duration = if (progress == null) CapFormat.duration(cap.durationSeconds) else null
    CapPressable(
        cap = cap,
        owned = owned,
        onClick = onClick,
        onAction = onAction,
        modifier =
            modifier
                .preloadsCap(cap.id)
                .fillMaxWidth()
                .background(if (isSelected) CapTheme.colors.panel else Color.Transparent)
                .semantics { selected = isSelected },
    ) {
        BoxWithConstraints(Modifier.fillMaxWidth().heightIn(min = 90.dp)) {
            val small = maxWidth < 360.dp || LocalDensity.current.fontScale > 1.3f
            val durationInText = small || (duration?.length ?: 0) > 8
            Row(
                modifier =
                    Modifier.fillMaxWidth()
                        .align(Alignment.Center)
                        .padding(
                            start = CapTheme.compactMargin,
                            end = 12.dp,
                            top = 12.dp,
                            bottom = 12.dp,
                        ),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                LibraryRowThumbnail(cap, small, duration.takeUnless { durationInText })
                Column(
                    modifier = Modifier.weight(1f).padding(start = if (small) 10.dp else 14.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Text(
                        text = title,
                        color = CapTheme.colors.onCanvas,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        style = CapType.control,
                    )
                    if (durationInText && duration != null) {
                        DurationLabel(duration, badge = false)
                    }
                    Text(
                        text = metadata(cap, owned),
                        color =
                            if (cap.isProcessing) CapTheme.colors.link
                            else CapTheme.colors.onCanvasSecondary,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        style = CapType.secondary,
                    )
                }
                if (progress != null) {
                    Text(
                        text = CapFormat.percentage(progress),
                        modifier = Modifier.padding(horizontal = 8.dp),
                        color = CapTheme.colors.link,
                        style = CapType.secondary.monospacedDigit(),
                    )
                } else if (SafeUrl.web(cap.shareUrl) != null) {
                    IconButton(onClick = { onAction(CapAction.CopyLink) }) {
                        Icon(
                            painterResource(CapIcons.Link),
                            contentDescription =
                                stringResource(R.string.library_copy_title_link, title),
                            modifier = Modifier.size(22.dp),
                            tint = CapTheme.colors.onCanvasSecondary,
                        )
                    }
                }
            }
            if (progress != null) {
                Box(
                    Modifier.align(Alignment.BottomStart)
                        .fillMaxWidth(progress.toFloat().coerceIn(0f, 1f))
                        .height(2.dp)
                        .background(CapTheme.colors.action)
                )
            }
        }
    }
}

@Composable
private fun LibraryRowThumbnail(cap: CapSummary, small: Boolean, duration: String?) {
    val width = if (small) 72.dp else 104.dp
    val shape = RoundedCornerShape(9.dp)
    Box(
        Modifier.size(width, if (small) 52.dp else 66.dp)
            .capShared("cap-thumb-${cap.id}", shape)
            .clip(shape)
    ) {
        val environment = LocalCapEnvironment.current
        val density = LocalDensity.current
        val request =
            SafeUrl.media(cap.thumbnailUrl, environment)?.let { url ->
                RemoteImageRequest(
                    url = url,
                    cacheKey =
                        cap.thumbnailCacheKey
                            ?: "cap-thumbnail:${cap.id}:${cap.updatedAt.toEpochMilli()}",
                    maxPixelSize = thumbnailBucket(with(density) { width.toPx() }),
                )
            }
        RemoteImage(request = request, modifier = Modifier.fillMaxSize()) {
            ThumbnailPlaceholder(isProcessing = cap.isProcessing)
        }
        if (cap.isProtected) {
            Icon(
                painter = painterResource(CapIcons.Lock),
                contentDescription = stringResource(R.string.thumbnail_protected),
                modifier =
                    Modifier.align(Alignment.TopStart)
                        .padding(4.dp)
                        .size(18.dp)
                        .background(Color.Black.copy(alpha = 0.7f), RoundedCornerShape(4.dp))
                        .padding(2.dp),
                tint = Color.White,
            )
        }
        if (duration != null) {
            DurationLabel(
                duration,
                badge = true,
                modifier =
                    Modifier.align(Alignment.BottomEnd)
                        .padding(6.dp)
                        .background(Color.Black.copy(alpha = 0.75f), RoundedCornerShape(4.dp))
                        .padding(horizontal = 5.dp, vertical = 1.dp),
            )
        }
    }
}

@Composable
private fun DurationLabel(duration: String, badge: Boolean, modifier: Modifier = Modifier) {
    val label = stringResource(R.string.thumbnail_duration_label, duration)
    Text(
        duration,
        modifier = modifier.semantics { contentDescription = label },
        color = if (badge) Color.White else CapTheme.colors.onCanvasSecondary,
        style =
            if (badge) CapType.control.copy(fontSize = 12.sp, lineHeight = 16.sp).monospacedDigit()
            else CapType.secondary.monospacedDigit(),
    )
}

@Composable
private fun metadata(cap: CapSummary, owned: Boolean): String {
    val upload = cap.upload
    if (upload != null && upload.phase == UploadPhase.ERROR) {
        return upload.processingError ?: upload.statusText
    }
    if (cap.isProcessing && upload != null) return upload.statusText
    val date = CapFormat.relative(cap.createdAt)
    return when {
        owned -> {
            val views =
                pluralStringResource(
                    R.plurals.library_views,
                    cap.viewCount,
                    CapFormat.count(cap.viewCount),
                )
            "$date · $views"
        }
        cap.ownerName.isNotEmpty() -> "${cap.ownerName} · $date"
        else -> date
    }
}
