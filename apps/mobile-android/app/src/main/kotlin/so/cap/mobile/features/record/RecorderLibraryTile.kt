package so.cap.mobile.features.record

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleStartEffect
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.RemoteImage
import so.cap.mobile.designsystem.RemoteImageRequest
import so.cap.mobile.designsystem.thumbnailBucket

private val TileSize = 52.dp
private val TileShape = RoundedCornerShape(12.dp)

@Composable
fun rememberLatestCap(session: SessionModel): CapSummary? {
    val key = session.currentLibraryKey ?: return null
    val library = session.library(key)
    LifecycleStartEffect(library) {
        library.loadIfNeeded()
        onStopOrDispose { library.pausePolling() }
    }
    return library.caps.maxByOrNull { it.createdAt }
}

@Composable
internal fun RecorderLibraryTile(
    latest: CapSummary?,
    saved: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    val label = stringResource(R.string.recorder_open_library)
    val state = latest?.let { stringResource(R.string.recorder_latest_cap, it.title) }
    Box(modifier.size(TileSize)) {
        Box(
            Modifier.matchParentSize()
                .clip(TileShape)
                .background(if (latest == null) Color.Transparent else colors.quietFill)
                .border(1.dp, colors.dialRim, TileShape)
                .clickable(
                    enabled = enabled,
                    role = Role.Button,
                    onClickLabel = label,
                    onClick = onClick,
                )
                .testTag("recorder-library")
                .semantics {
                    contentDescription = label
                    if (state != null) stateDescription = state
                },
            contentAlignment = Alignment.Center,
        ) {
            if (latest == null) {
                LibraryGlyph(colors.text)
            } else {
                LatestThumbnail(latest)
            }
        }
        if (saved) {
            Box(
                Modifier.align(Alignment.TopEnd)
                    .offset(x = 4.dp, y = (-4).dp)
                    .size(12.dp)
                    .clip(CircleShape)
                    .background(colors.blue)
                    .border(2.dp, colors.dialFace, CircleShape)
                    .testTag("recorder-library-new")
            )
        }
    }
}

@Composable
private fun LatestThumbnail(cap: CapSummary) {
    val environment = LocalCapEnvironment.current
    val density = LocalDensity.current
    val request =
        SafeUrl.media(cap.thumbnailUrl, environment)?.let { url ->
            RemoteImageRequest(
                url = url,
                cacheKey =
                    cap.thumbnailCacheKey
                        ?: "cap-thumbnail:${cap.id}:${cap.updatedAt.toEpochMilli()}",
                maxPixelSize = thumbnailBucket(with(density) { TileSize.toPx() }),
            )
        }
    RemoteImage(
        request = request,
        modifier = Modifier.fillMaxSize().testTag("recorder-library-thumbnail"),
    ) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            LibraryGlyph(CapTheme.colors.textSecondary)
        }
    }
}

@Composable
private fun LibraryGlyph(tint: Color) {
    Icon(
        painterResource(R.drawable.ic_cap_library),
        contentDescription = null,
        modifier = Modifier.size(24.dp).testTag("recorder-library-glyph"),
        tint = tint,
    )
}
