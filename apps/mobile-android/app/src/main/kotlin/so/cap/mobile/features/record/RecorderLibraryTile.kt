package so.cap.mobile.features.record

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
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
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleStartEffect
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.RemoteImage
import so.cap.mobile.designsystem.RemoteImageRequest
import so.cap.mobile.designsystem.thumbnailBucket

private val TileSize = 26.dp
private val TileShape = RoundedCornerShape(12.dp)

@Composable
fun rememberLatestCap(session: SessionModel): CapSummary? {
    val key = session.currentLibraryKey ?: return null
    val library = session.library(key)
    LifecycleStartEffect(library) {
        library.loadIfNeeded()
        onStopOrDispose { library.pausePolling() }
    }
    val folders = if (key.scope == LibraryScope.Personal) library.folders else emptyList()
    var inFolders by remember(library) { mutableStateOf(emptyList<CapSummary>()) }
    LaunchedEffect(library, folders) {
        val user = session.credentials.userId
        inFolders = session.foldered.known(user, folders)
        inFolders = session.foldered.newest(user, folders)
    }
    return (library.caps + inFolders).maxByOrNull { it.createdAt }
}

@Composable
internal fun RecorderLibraryTile(
    latest: CapSummary?,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    val label = stringResource(R.string.recorder_open_library)
    val state = latest?.let { stringResource(R.string.recorder_latest_cap, it.title) }
    Row(
        modifier
            .defaultMinSize(minHeight = CapTheme.touchTarget)
            .clip(TileShape)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .testTag("recorder-library")
            .semantics {
                contentDescription = label
                if (state != null) stateDescription = state
            }
            .padding(horizontal = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Box(Modifier.size(TileSize), contentAlignment = Alignment.Center) {
            if (latest == null) {
                LibraryGlyph(colors.onCanvas)
            } else {
                Box(
                    Modifier.fillMaxSize().clip(RoundedCornerShape(6.dp)).background(colors.panel)
                ) {
                    RecordingThumbnail(
                        latest,
                        TileSize,
                        Modifier.fillMaxSize().testTag("recorder-library-thumbnail"),
                    ) {
                        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                            LibraryGlyph(CapTheme.colors.onCanvasSecondary)
                        }
                    }
                }
            }
        }
        Text(
            stringResource(R.string.record_library),
            style = CapType.control,
            color = colors.onCanvas,
        )
    }
}

@Composable
internal fun RecordingThumbnail(
    cap: CapSummary,
    size: Dp,
    modifier: Modifier,
    fallback: @Composable () -> Unit,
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
                maxPixelSize = thumbnailBucket(with(density) { size.toPx() }),
            )
        }
    RemoteImage(request, modifier, placeholder = fallback)
}

@Composable
private fun LibraryGlyph(tint: Color) {
    Icon(
        painterResource(CapIcons.Library),
        contentDescription = null,
        modifier = Modifier.size(24.dp).testTag("recorder-library-glyph"),
        tint = tint,
    )
}
