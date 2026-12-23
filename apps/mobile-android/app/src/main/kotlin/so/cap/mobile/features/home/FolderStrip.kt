package so.cap.mobile.features.home

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.kit.CapSummary
import so.cap.kit.Folder
import so.cap.kit.FolderColor
import so.cap.mobile.R
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.designsystem.CapChevron
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capShared
import so.cap.mobile.designsystem.thumbnailBucket

@Composable
fun FolderColor.tint(): Color =
    when (this) {
        FolderColor.NORMAL -> CapTheme.colors.mutedControl
        FolderColor.BLUE -> CapTheme.colors.blue
        FolderColor.RED -> Color(0xFFE5636B)
        FolderColor.YELLOW -> Color(0xFFE5B93A)
    }

internal const val FOLDER_PEEKS = 3

internal fun folderPictureKey(folderId: String, capId: String) = "folder-$folderId-$capId"

@Composable
internal fun FolderStrip(
    folders: List<Folder>,
    contents: (Folder) -> LibraryModel,
    onOpen: (Folder) -> Unit,
    margin: Dp,
    modifier: Modifier = Modifier,
) {
    LazyRow(
        modifier = modifier.fillMaxWidth(),
        state = rememberLazyListState(),
        contentPadding = PaddingValues(horizontal = margin),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        items(folders, key = { it.id }) { folder ->
            val library = remember(folder.id) { contents(folder) }
            LaunchedEffect(library, folder.videoCount) {
                if (folder.videoCount > 0) library.prefetch(folder.videoCount)
            }
            FolderPocket(
                folder,
                library.caps.take(FOLDER_PEEKS),
                Modifier.animateItem(),
                onOpen = { onOpen(folder) },
            )
        }
    }
}

@Composable
private fun FolderPocket(
    folder: Folder,
    inside: List<CapSummary>,
    modifier: Modifier,
    onOpen: () -> Unit,
) {
    val count =
        pluralStringResource(R.plurals.folder_cap_count, folder.videoCount, folder.videoCount)
    val label = stringResource(R.string.folder_label, folder.name, count)
    val scale = LocalDensity.current.fontScale.coerceIn(1f, 1.6f)
    val front = POCKET_FRONT * scale
    val back = folder.color.pocket(0.34f)
    Box(
        modifier
            .size(POCKET_WIDTH, front + POCKET_RISE)
            .clickable(role = Role.Button, onClick = onOpen)
            .clearAndSetSemantics { contentDescription = label }
    ) {
        Box(
            Modifier.fillMaxSize().padding(top = 14.dp).drawBehind {
                val radius = CornerRadius(14.dp.toPx())
                drawRoundRect(back, size = Size(size.width, size.height), cornerRadius = radius)
                drawRoundRect(
                    back,
                    Offset(0f, -8.dp.toPx()),
                    Size(size.width * 0.38f, 28.dp.toPx()),
                    CornerRadius(8.dp.toPx()),
                )
            }
        )
        FolderPictures(folder, inside, POCKET_PICTURE, Modifier.padding(start = 10.dp, top = 12.dp))
        Column(
            Modifier.align(Alignment.BottomCenter)
                .fillMaxWidth()
                .height(front)
                .background(folder.color.pocket(0.16f), RoundedCornerShape(14.dp))
                .padding(horizontal = 12.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.Center,
        ) {
            Text(
                folder.name,
                color = CapTheme.colors.onCanvas,
                style = CapType.secondary.copy(fontWeight = CapType.control.fontWeight),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                count,
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.caption,
                maxLines = 1,
            )
        }
    }
}

@Composable
private fun FolderColor.pocket(strength: Float): Color =
    lerp(
        if (CapTheme.colors.isDark) CapTheme.colors.panel else CapTheme.colors.canvas,
        tint(),
        strength,
    )

@Composable
private fun FolderPictures(
    folder: Folder,
    inside: List<CapSummary>,
    width: Dp,
    modifier: Modifier = Modifier,
) {
    val step = width * 0.52f
    val pixels = with(LocalDensity.current) { thumbnailBucket(width.toPx()) }
    Box(modifier) {
        inside.forEachIndexed { index, cap ->
            CapPicture(
                cap = cap,
                pixels = pixels,
                modifier =
                    Modifier.offset(x = step * index, y = if (index == 1) 0.dp else 3.dp)
                        .size(width, width * 9 / 16)
                        .graphicsLayer { rotationZ = (index - 1) * 3f }
                        .capShared(folderPictureKey(folder.id, cap.id)),
                showsLabels = false,
            )
        }
    }
}

private val POCKET_WIDTH = 152.dp
private val POCKET_FRONT = 54.dp
private val POCKET_RISE = 48.dp
private val POCKET_PICTURE = 64.dp

@Composable
fun LibraryFolderRow(
    folder: Folder,
    onOpen: (Folder) -> Unit,
    modifier: Modifier = Modifier,
    marks: List<IntRange> = emptyList(),
) {
    val count =
        pluralStringResource(R.plurals.folder_cap_count, folder.videoCount, folder.videoCount)
    val label = stringResource(R.string.folder_label, folder.name, count)
    Row(
        modifier
            .fillMaxWidth()
            .clickable(role = Role.Button, onClick = { onOpen(folder) })
            .clearAndSetSemantics { contentDescription = label }
            .heightIn(min = 60.dp)
            .padding(vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier.size(48.dp, 40.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(folder.color.pocket(0.2f)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(CapIcons.Folder),
                contentDescription = null,
                modifier = Modifier.size(22.dp),
                tint = CapTheme.colors.onCanvas,
            )
        }
        Column(Modifier.weight(1f)) {
            Text(
                marked(folder.name, marks),
                color = CapTheme.colors.onCanvas,
                style = CapType.control,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Text(count, color = CapTheme.colors.onCanvasSecondary, style = CapType.caption)
        }
        CapChevron()
    }
}
