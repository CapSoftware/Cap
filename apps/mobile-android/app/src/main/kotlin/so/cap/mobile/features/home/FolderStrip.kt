package so.cap.mobile.features.home

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.kit.Folder
import so.cap.kit.FolderColor
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun FolderColor.tint(): Color =
    when (this) {
        FolderColor.NORMAL -> MaterialTheme.colorScheme.primary
        FolderColor.BLUE -> CapTheme.colors.blue
        FolderColor.RED -> MaterialTheme.colorScheme.error
        FolderColor.YELLOW -> CapTheme.colors.caution
    }

@Composable
fun FolderStrip(
    folders: List<Folder>,
    onOpen: (Folder) -> Unit,
    modifier: Modifier = Modifier,
) {
    LazyRow(
        modifier = modifier,
        contentPadding = PaddingValues(horizontal = CapTheme.spacing, vertical = 2.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        items(folders, key = { it.id }) { folder ->
            val count =
                pluralStringResource(
                    R.plurals.folder_cap_count,
                    folder.videoCount,
                    folder.videoCount,
                )
            val label = stringResource(R.string.folder_label, folder.name, count)
            val shape = RoundedCornerShape(FOLDER_RADIUS)
            Row(
                modifier =
                    Modifier.clip(shape)
                        .background(MaterialTheme.colorScheme.surfaceContainer, shape)
                        .clickable(role = Role.Button, onClick = { onOpen(folder) })
                        .widthIn(min = 132.dp, max = 240.dp)
                        .padding(horizontal = 14.dp, vertical = 10.dp)
                        .clearAndSetSemantics { contentDescription = label },
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_folder),
                    contentDescription = null,
                    modifier = Modifier.size(24.dp),
                    tint = folder.color.tint(),
                )
                Column(verticalArrangement = Arrangement.spacedBy(1.dp)) {
                    Text(
                        text = folder.name,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        style = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold),
                    )
                    Text(
                        text = count,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        style = CapType.caption,
                    )
                }
            }
        }
    }
}

@Composable
fun LibraryFolderRow(
    folder: Folder,
    onOpen: (Folder) -> Unit,
    modifier: Modifier = Modifier,
) {
    val count =
        pluralStringResource(R.plurals.folder_cap_count, folder.videoCount, folder.videoCount)
    val label = stringResource(R.string.folder_label, folder.name, count)
    val shape = RoundedCornerShape(CapTheme.cardRadius)
    Column(
        modifier.fillMaxWidth().padding(horizontal = CapTheme.compactMargin).padding(top = 12.dp)
    ) {
        Row(
            modifier =
                Modifier.fillMaxWidth()
                    .heightIn(min = 58.dp)
                    .background(CapTheme.colors.panel, shape)
                    .clickable(role = Role.Button, onClick = { onOpen(folder) })
                    .clip(shape)
                    .padding(horizontal = 14.dp, vertical = 10.dp)
                    .clearAndSetSemantics { contentDescription = label },
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_cap_folder),
                contentDescription = null,
                modifier = Modifier.size(24.dp),
                tint = CapTheme.colors.link,
            )
            Text(
                text = folder.name,
                modifier = Modifier.weight(1f),
                color = CapTheme.colors.onCanvas,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                style = CapType.control,
            )
            Text(
                text = CapFormat.count(folder.videoCount),
                color = CapTheme.colors.onCanvasSecondary,
                maxLines = 1,
                style = CapType.bodyText,
            )
            LibraryChevron()
        }
    }
}

@Composable
internal fun LibraryChevron() {
    Icon(
        painterResource(R.drawable.ic_cap_chevron_right),
        contentDescription = null,
        modifier = Modifier.size(16.dp),
        tint = CapTheme.colors.onCanvasSecondary,
    )
}

private val FOLDER_RADIUS = 16.dp
