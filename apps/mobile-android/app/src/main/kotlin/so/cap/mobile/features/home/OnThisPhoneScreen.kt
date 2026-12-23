package so.cap.mobile.features.home

import android.graphics.Bitmap
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import java.time.ZoneId
import so.cap.kit.CapFormat
import so.cap.kit.LibraryTimeline
import so.cap.mobile.R
import so.cap.mobile.app.OnThisPhone
import so.cap.mobile.app.PhoneItem
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capShared

/** What is kept on this phone, and where they lead. */
@Immutable
class LibraryPhone(
    val here: OnThisPhone,
    val onOpenAll: () -> Unit,
    val onOpen: (PhoneItem) -> Unit,
)

internal fun phonePictureKey(id: String) = "phone-$id"

@Composable
fun OnThisPhoneScreen(
    phone: OnThisPhone,
    toasts: ToastCenter,
    onBack: () -> Unit,
    onOpen: (PhoneItem) -> Unit,
) {
    val lifecycle = LocalLifecycleOwner.current
    LaunchedEffect(phone, lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) { phone.follow() }
    }
    val items = phone.items
    val grid = rememberLazyGridState()
    val title = stringResource(R.string.library_on_phone)
    val context = LocalContext.current
    val delete: (PhoneItem) -> Unit = { item ->
        phone.delete(item)
        toasts.show(
            context.getString(
                if (item.screenshot != null) R.string.library_screenshot_deleted
                else R.string.library_recording_deleted
            ),
            CapIcons.Delete,
            Toast.Style.Info,
            Toast.Action(context.getString(R.string.library_undo)) { phone.undo() },
        )
    }
    val timeline = remember(items) { LibraryTimeline(zone = ZoneId.systemDefault()) }
    Surface(
        modifier = Modifier.fillMaxSize(),
        color = CapTheme.colors.canvas,
        contentColor = CapTheme.colors.onCanvas,
    ) {
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val margin = CapTheme.compactMargin
            val large = LocalDensity.current.fontScale > 1.3f
            val columns =
                if (large && maxWidth < 600.dp) 1 else pictureColumns(maxWidth - margin * 2)
            Column(
                Modifier.fillMaxSize()
                    .windowInsetsPadding(
                        WindowInsets.safeDrawing.only(
                            WindowInsetsSides.Top + WindowInsetsSides.Horizontal
                        )
                    )
            ) {
                LibraryBar(
                    title = title,
                    onBack = onBack,
                    backLabel = stringResource(R.string.navigate_back),
                    grid = grid,
                    selection = rememberLibrarySelection(),
                    onSelectAll = null,
                    actions = {},
                )
                LazyVerticalGrid(
                    columns = GridCells.Fixed(columns),
                    modifier = Modifier.fillMaxSize().testTag("on-this-phone"),
                    state = grid,
                    contentPadding =
                        PaddingValues(
                            start = margin,
                            end = margin,
                            bottom =
                                32.dp +
                                    WindowInsets.navigationBars
                                        .asPaddingValues()
                                        .calculateBottomPadding(),
                        ),
                    horizontalArrangement = Arrangement.spacedBy(GAP),
                ) {
                    item(key = "title", span = { GridItemSpan(maxLineSpan) }) {
                        LibraryTitle(
                            title,
                            Modifier.padding(bottom = 8.dp),
                            detail =
                                stringResource(R.string.library_on_phone_detail).takeIf {
                                    items.isNotEmpty()
                                },
                        )
                    }
                    if (items.isEmpty()) {
                        item(key = "empty", span = { GridItemSpan(maxLineSpan) }) {
                            LibraryMessage(
                                stringResource(R.string.library_on_phone_empty),
                                stringResource(R.string.library_on_phone_empty_message),
                                Modifier.padding(top = 72.dp),
                            )
                        }
                    }
                    items(items, key = { it.id }) { item ->
                        PhoneTile(
                            phone,
                            item,
                            item.stamp(timeline),
                            Modifier.animateItem().padding(bottom = 16.dp),
                            onOpen = { onOpen(item) },
                            onDelete = { delete(item) },
                        )
                    }
                }
            }
        }
    }
}

@Composable
internal fun PhoneItem.name(): String =
    if (screenshot != null) stringResource(R.string.cap_kind_screenshot)
    else video?.title?.ifEmpty { null } ?: stringResource(R.string.cap_untitled)

@Composable
private fun PhoneItem.openLabel(): String =
    stringResource(
        if (screenshot != null) R.string.library_edit_screenshot
        else R.string.library_edit_recording
    )

/** When it was made, and whether a copy has left the phone. */
@Composable
internal fun PhoneItem.stamp(timeline: LibraryTimeline): String {
    val stamp = timeline.stamp(createdAt)
    return if (screenshot?.isUploaded == true) "$stamp · ${stringResource(R.string.upload_done)}"
    else stamp
}

/** "3 recordings", "3 screenshots", or "3 items" for some of each. */
@Composable
internal fun List<PhoneItem>.count(): String =
    pluralStringResource(
        when {
            all { it.screenshot != null } -> R.plurals.library_screenshots
            none { it.screenshot != null } -> R.plurals.library_recordings
            else -> R.plurals.library_items
        },
        size,
        size,
    )

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun PhoneTile(
    phone: OnThisPhone,
    item: PhoneItem,
    stamp: String,
    modifier: Modifier,
    onOpen: () -> Unit,
    onDelete: () -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    val delete = stringResource(R.string.cap_action_delete)
    Box(modifier) {
        Column(
            Modifier.fillMaxWidth()
                .combinedClickable(
                    role = Role.Button,
                    onClickLabel = item.openLabel(),
                    onLongClickLabel = stringResource(R.string.cap_actions_action),
                    onLongClick = { open = true },
                    onClick = onOpen,
                )
                .semantics {
                    customActions =
                        listOf(
                            CustomAccessibilityAction(delete) {
                                onDelete()
                                true
                            }
                        )
                }
        ) {
            PhonePicture(
                phone,
                item,
                Modifier.fillMaxWidth().aspectRatio(16f / 9f).capShared(phonePictureKey(item.id)),
            )
            PhoneCaption(item, stamp, Modifier.padding(top = 8.dp))
        }
        CapMenu(open, onDismiss = { open = false }) {
            CapMenuItem(
                delete,
                icon = CapIcons.Delete,
                onClick = {
                    open = false
                    onDelete()
                },
            )
        }
    }
}

@Composable
private fun PhoneCaption(
    item: PhoneItem,
    detail: String,
    modifier: Modifier = Modifier,
    marks: List<IntRange> = emptyList(),
) {
    Column(modifier) {
        Text(
            marked(item.name(), marks),
            color = CapTheme.colors.onCanvas,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            style = CapType.control,
        )
        Text(
            detail,
            Modifier.padding(top = 1.dp),
            color = CapTheme.colors.onCanvasSecondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            style = CapType.caption,
        )
    }
}

/** A item on this phone among the search results. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun PhoneListItem(
    phone: OnThisPhone,
    item: PhoneItem,
    stamp: String,
    marks: List<IntRange>,
    modifier: Modifier = Modifier,
    onOpen: () -> Unit,
) {
    val place = stringResource(R.string.library_on_phone)
    Row(
        modifier
            .fillMaxWidth()
            .combinedClickable(
                role = Role.Button,
                onClickLabel = item.openLabel(),
                onClick = onOpen,
            )
            .padding(vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        PhonePicture(phone, item, Modifier.width(LIST_PICTURE).aspectRatio(16f / 9f))
        PhoneCaption(item, "$stamp · $place", Modifier.weight(1f), marks)
    }
}

@Composable
internal fun PhonePicture(
    phone: OnThisPhone,
    item: PhoneItem,
    modifier: Modifier = Modifier,
    showsDuration: Boolean = true,
) {
    val frame by
        produceState<Bitmap?>(phone.knownPicture(item), phone, item.pictureKey) {
            if (value == null) value = phone.picture(item)
        }
    Box(modifier.clip(PictureShape)) {
        val shown = frame
        if (shown == null) {
            BlankPicture(Modifier.matchParentSize())
        } else {
            Image(
                shown.asImageBitmap(),
                contentDescription = null,
                Modifier.matchParentSize(),
                contentScale = ContentScale.Crop,
            )
        }
        Box(Modifier.matchParentSize().border(1.dp, pictureEdge(), PictureShape))
        if (showsDuration) {
            CapFormat.duration(item.video?.durationSeconds)?.let {
                PictureLabel(
                    it,
                    Modifier.align(Alignment.BottomEnd),
                    spoken = stringResource(R.string.thumbnail_duration_label, it),
                )
            }
        }
    }
}
