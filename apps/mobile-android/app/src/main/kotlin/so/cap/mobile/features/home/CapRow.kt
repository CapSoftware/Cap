package so.cap.mobile.features.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.kit.UploadPhase
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.RemoteImage
import so.cap.mobile.designsystem.RemoteImageRequest
import so.cap.mobile.designsystem.ThumbnailPlaceholder
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.thumbnailBucket

@Composable
fun CapRow(
    cap: CapSummary,
    userId: String,
    onClick: () -> Unit,
    onAction: (CapAction) -> Unit,
    modifier: Modifier = Modifier,
    isSelected: Boolean = false,
    bottomHairline: Boolean = true,
) {
    val owned = cap.isOwned(userId)
    val highlight =
        if (isSelected) MaterialTheme.colorScheme.primary.copy(alpha = 0.10f) else Color.Transparent
    CapPressable(
        cap = cap,
        owned = owned,
        onClick = onClick,
        onAction = onAction,
        modifier =
            modifier.fillMaxWidth().background(highlight).semantics { selected = isSelected },
    ) {
        Box(Modifier.fillMaxWidth().defaultMinSize(minHeight = 80.dp)) {
            Row(
                modifier =
                    Modifier.fillMaxWidth()
                        .align(Alignment.Center)
                        .padding(horizontal = CapTheme.pageMargin, vertical = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                LibraryRowThumbnail(cap)
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(3.dp),
                ) {
                    Text(
                        text = cap.title.ifEmpty { stringResource(R.string.cap_untitled) },
                        color = MaterialTheme.colorScheme.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        style = CapType.rowTitle,
                    )
                    Text(
                        text = metadata(cap, owned),
                        color =
                            if (cap.isProcessing) CapTheme.colors.blue
                            else CapTheme.colors.textSecondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        style = CapType.metadata,
                    )
                }
                trailing(cap)?.let { label ->
                    Text(
                        text = label,
                        color =
                            if (cap.isProcessing) CapTheme.colors.blue
                            else MaterialTheme.colorScheme.onSurface,
                        maxLines = 1,
                        style = CapType.detailTitle.monospacedDigit(),
                    )
                }
            }
            val upload = cap.upload
            if (upload != null && cap.isProcessing) {
                Box(
                    Modifier.align(Alignment.BottomStart)
                        .fillMaxWidth(upload.fractionCompleted.toFloat().coerceIn(0f, 1f))
                        .height(2.dp)
                        .background(CapTheme.colors.blue)
                )
            }
            if (bottomHairline) {
                Box(Modifier.align(Alignment.BottomCenter)) {
                    CapHairline(Modifier.padding(start = CapTheme.pageMargin + 64.dp))
                }
            }
        }
    }
}

@Composable
private fun LibraryRowThumbnail(cap: CapSummary) {
    Box(Modifier.size(48.dp).clip(RoundedCornerShape(CapTheme.thumbnailRadius))) {
        val environment = LocalCapEnvironment.current
        val density = LocalDensity.current
        val request =
            SafeUrl.media(cap.thumbnailUrl, environment)?.let { url ->
                RemoteImageRequest(
                    url = url,
                    cacheKey =
                        cap.thumbnailCacheKey
                            ?: "cap-thumbnail:${cap.id}:${cap.updatedAt.toEpochMilli()}",
                    maxPixelSize = thumbnailBucket(with(density) { 48.dp.toPx() }),
                )
            }
        RemoteImage(request = request, modifier = Modifier.fillMaxSize()) {
            ThumbnailPlaceholder(isProcessing = cap.isProcessing)
        }
        if (cap.isProtected) {
            Icon(
                painter = painterResource(R.drawable.ic_lock),
                contentDescription = stringResource(R.string.thumbnail_protected),
                modifier =
                    Modifier.align(Alignment.BottomEnd)
                        .padding(4.dp)
                        .size(12.dp)
                        .background(Color.Black.copy(alpha = 0.45f), RoundedCornerShape(6.dp))
                        .padding(2.dp),
                tint = Color.White,
            )
        }
    }
}

private fun metadata(cap: CapSummary, owned: Boolean): String {
    val upload = cap.upload
    if (upload != null && upload.phase == UploadPhase.ERROR) {
        return upload.processingError ?: upload.statusText
    }
    if (cap.isProcessing && upload != null) return upload.statusText.lowercase()
    return buildList {
            if (!owned && cap.ownerName.isNotEmpty()) add(cap.ownerName)
            add(CapFormat.relative(cap.createdAt))
            if (owned) add("${CapFormat.count(cap.viewCount)} views")
        }
        .joinToString(", ")
}

private fun trailing(cap: CapSummary): String? {
    val upload = cap.upload
    if (upload != null && cap.isProcessing) {
        return CapFormat.percentage(upload.fractionCompleted)
    }
    return CapFormat.duration(cap.durationSeconds)
}
