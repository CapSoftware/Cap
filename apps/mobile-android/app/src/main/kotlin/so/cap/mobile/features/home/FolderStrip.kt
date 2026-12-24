package so.cap.mobile.features.home

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.kit.CapSummary
import so.cap.kit.Folder
import so.cap.kit.FolderColor
import so.cap.mobile.R
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.OnThisPhone
import so.cap.mobile.app.PhoneItem
import so.cap.mobile.designsystem.CapChevron
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem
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

// The third picture would land under the search bar and jump behind it.
internal const val FOLDER_FLIGHTS = 2

internal fun folderPictureKey(folderId: String, capId: String) = "folder-$folderId-$capId"

@Composable
internal fun FolderStrip(
    folders: List<Folder>,
    contents: (Folder) -> LibraryModel,
    known: suspend (List<Folder>) -> List<CapSummary>,
    isOffline: Boolean,
    onOpen: (Folder) -> Unit,
    onManage: ((Folder) -> Unit)?,
    phone: LibraryPhone?,
    margin: Dp,
    modifier: Modifier = Modifier,
) {
    val onPhone = phone?.here?.items.orEmpty()
    val strip = rememberLazyListState()
    val seen by produceState(emptyList<CapSummary>(), folders) { value = known(folders) }
    // The phone's pocket arrives in front of the folders. A strip at its start has to show it.
    DisposableEffect(strip, onPhone.isEmpty()) {
        if (strip.firstVisibleItemIndex == 0 && strip.firstVisibleItemScrollOffset == 0) {
            strip.requestScrollToItem(0)
        }
        onDispose {}
    }
    LazyRow(
        modifier = modifier.fillMaxWidth(),
        state = strip,
        contentPadding = PaddingValues(horizontal = margin),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (phone != null && onPhone.isNotEmpty()) {
            item(key = "on-this-phone") {
                PhonePocket(phone.here, onPhone, Modifier.animateItem(), phone.onOpenAll)
            }
        }
        items(folders, key = { it.id }) { folder ->
            val library = remember(folder.id) { contents(folder) }
            LaunchedEffect(library, folder.videoCount, isOffline) {
                if (folder.videoCount > 0) library.prefetch(folder.videoCount)
            }
            var missing by remember(library, isOffline) { mutableStateOf(emptySet<String>()) }
            val caps =
                if (library.status == LibraryModel.Status.Loaded) library.caps
                else seen.filter { it.folderId == folder.id }
            FolderPocket(
                folder,
                caps.filter { it.id !in missing }.take(FOLDER_PEEKS),
                onMissing = { missing = missing + it },
                Modifier.animateItem(),
                onOpen = { onOpen(folder) },
                onManage = onManage?.let { manage -> { manage(folder) } },
            )
        }
    }
}

@Composable
private fun FolderPocket(
    folder: Folder,
    inside: List<CapSummary>,
    onMissing: (String) -> Unit,
    modifier: Modifier,
    onOpen: () -> Unit,
    onManage: (() -> Unit)?,
) {
    val pixels = with(LocalDensity.current) { thumbnailBucket(POCKET_PICTURE.toPx()) }
    var open by remember { mutableStateOf(false) }
    Box(modifier) {
        Pocket(
            name = folder.name,
            count =
                pluralStringResource(
                    R.plurals.folder_cap_count,
                    folder.videoCount,
                    folder.videoCount,
                ),
            label = { name, count -> stringResource(R.string.folder_label, name, count) },
            color = { folder.color.pocket(it) },
            pictures = inside.size,
            onOpen = onOpen,
            onHold = onManage?.let { { open = true } },
        ) { index, picture ->
            val cap = inside[index]
            val key = folderPictureKey(folder.id, cap.id)
            CapPicture(
                cap = cap,
                pixels = pixels,
                modifier =
                    picture.then(if (index < FOLDER_FLIGHTS) Modifier.capShared(key) else Modifier),
                showsLabels = false,
                onMissing = { onMissing(cap.id) },
            )
        }
        if (onManage != null) {
            CapMenu(open, onDismiss = { open = false }) {
                ManageFolderItem {
                    open = false
                    onManage()
                }
            }
        }
    }
}

// Cap's server lets a phone make folders and fill them, and nothing else.
@Composable
internal fun ManageFolderItem(onClick: () -> Unit) {
    CapMenuItem(
        stringResource(R.string.library_manage_folder),
        icon = CapIcons.External,
        detail = stringResource(R.string.library_on_website),
        onClick = onClick,
    )
}

@Composable
private fun PhonePocket(
    phone: OnThisPhone,
    items: List<PhoneItem>,
    modifier: Modifier,
    onOpen: () -> Unit,
) {
    val inside = items.take(FOLDER_PEEKS)
    Pocket(
        name = stringResource(R.string.library_on_phone),
        count = items.count(),
        label = { name, amount -> "$name, $amount" },
        color = { FolderColor.NORMAL.pocket(it) },
        pictures = inside.size,
        modifier = modifier,
        onOpen = onOpen,
    ) { index, picture ->
        val item = inside[index]
        PhonePicture(
            phone,
            item,
            picture.then(
                if (index < FOLDER_FLIGHTS) Modifier.capShared(phonePictureKey(item.id))
                else Modifier
            ),
            showsDuration = false,
        )
    }
}

@Composable
private fun Pocket(
    name: String,
    count: String,
    label: @Composable (name: String, count: String) -> String,
    color: @Composable (strength: Float) -> Color,
    pictures: Int,
    onOpen: () -> Unit,
    modifier: Modifier = Modifier,
    onHold: (() -> Unit)? = null,
    picture: @Composable (index: Int, modifier: Modifier) -> Unit,
) {
    val spoken = label(name, count)
    val scale = LocalDensity.current.fontScale.coerceIn(1f, 1.6f)
    val front = POCKET_FRONT * scale
    val back = color(0.34f)
    val holds = stringResource(R.string.cap_actions_action)
    Box(
        modifier
            .size(POCKET_WIDTH * scale.coerceAtMost(1.3f), front + POCKET_RISE)
            .combinedClickable(
                role = Role.Button,
                onLongClickLabel = holds.takeIf { onHold != null },
                onLongClick = onHold,
                onClick = onOpen,
            )
            .semantics { contentDescription = spoken }
    ) {
        Box(
            Modifier.fillMaxSize().padding(top = 18.dp).drawBehind {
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
        PocketPictures(
            pictures,
            back,
            Modifier.padding(top = 2.dp + POCKET_STEP * (FOLDER_PEEKS - pictures)),
            picture,
        )
        Column(
            Modifier.align(Alignment.BottomCenter)
                .fillMaxWidth()
                .height(front)
                .background(color(0.16f), RoundedCornerShape(14.dp))
                .padding(horizontal = 12.dp, vertical = 8.dp)
                .clearAndSetSemantics {},
            verticalArrangement = Arrangement.Center,
        ) {
            Text(
                name,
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

// The newest lies in front; the ones behind it only show their top edge. A picture ends just inside
// the pocket, so one that flies home never covers the folder's name.
@Composable
private fun PocketPictures(
    count: Int,
    gap: Color,
    modifier: Modifier,
    picture: @Composable (index: Int, modifier: Modifier) -> Unit,
) {
    Box(
        modifier.fillMaxWidth().clearAndSetSemantics {},
        contentAlignment = Alignment.TopCenter,
    ) {
        repeat(count) { behind ->
            val index = count - 1 - behind
            val width = POCKET_PICTURE - POCKET_STEP * 2 * index
            picture(
                index,
                Modifier.padding(top = POCKET_STEP * behind)
                    .drawBehind {
                        val edge = 1.5.dp.toPx()
                        drawRoundRect(
                            gap,
                            Offset(-edge, -edge),
                            Size(size.width + edge * 2, size.height + edge * 2),
                            CornerRadius(CapTheme.thumbnailRadius.toPx()),
                        )
                    }
                    .size(width, POCKET_SHOWN),
            )
        }
    }
}

private val POCKET_WIDTH = 152.dp
private val POCKET_FRONT = 54.dp
private val POCKET_RISE = 56.dp
private val POCKET_PICTURE = 128.dp
private val POCKET_SHOWN = 48.dp
private val POCKET_STEP = 6.dp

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
