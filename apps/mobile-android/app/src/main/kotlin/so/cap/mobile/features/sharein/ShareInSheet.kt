package so.cap.mobile.features.sharein

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapChoiceRow
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapSheetScope
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.clearOfCursor
import so.cap.mobile.designsystem.rememberCapHaptics

@Composable
internal fun ShareInSheet(
    model: ShareInModel,
    onClose: () -> Unit,
    onOpenCap: () -> Unit,
    onSent: (ShareInStatus.Sent) -> Unit,
) {
    if (model.status == ShareInStatus.Opening) return
    var choosing by rememberSaveable { mutableStateOf(false) }
    val sending = model.status == ShareInStatus.Sending
    CapSheet(
        onDismiss = onClose,
        title =
            stringResource(
                if (choosing) R.string.share_in_choose_folder else R.string.share_in_title
            ),
        closeLabel = null,
        dismissible = !sending,
    ) {
        val haptics = rememberCapHaptics()
        LaunchedEffect(model.status) {
            val sent = model.status as? ShareInStatus.Sent ?: return@LaunchedEffect
            haptics.confirm()
            close { onSent(sent) }
        }
        when (model.status) {
            ShareInStatus.SignedOut ->
                Message(R.string.share_in_signed_out, R.string.share_in_open_cap) {
                    close(onOpenCap)
                }
            ShareInStatus.Unreadable ->
                Message(R.string.share_in_unreadable, R.string.action_done) { close() }
            else ->
                if (choosing) Folders(model) { choosing = false }
                else Form(model, sending) { choosing = true }
        }
    }
}

@Composable
private fun Form(model: ShareInModel, sending: Boolean, onChooseFolder: () -> Unit) {
    val focus = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    val single = model.items.singleOrNull()
    Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
        if (single != null) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Preview(single)
                NameField(model, enabled = !sending, Modifier.weight(1f))
            }
        } else {
            Previews(model.items)
        }
        if (model.folders.isNotEmpty()) {
            CapListGroup {
                CapListRow(
                    stringResource(R.string.share_in_folder),
                    icon = CapIcons.Folder,
                    value = model.folder?.name ?: stringResource(R.string.home_title_personal),
                    enabled = !sending,
                    onClick = {
                        keyboard?.hide()
                        focus.clearFocus()
                        onChooseFolder()
                    },
                )
            }
        }
        model.error?.let {
            Text(
                it,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                style = CapType.secondary,
                color = CapTheme.colors.warning,
            )
        }
        val count = model.items.size
        CapButton(
            if (single != null) stringResource(R.string.share_in_upload)
            else pluralStringResource(R.plurals.share_in_upload_many, count, count),
            model::send,
            Modifier.fillMaxWidth(),
            loading = sending,
        )
    }
}

@Composable
private fun Preview(item: SharedItem) {
    val picture = item.picture ?: return
    Box(
        Modifier.height(PREVIEW_HEIGHT)
            .aspectRatio((picture.width.toFloat() / picture.height).coerceIn(NARROWEST, WIDEST))
            .clip(PREVIEW_SHAPE)
            .background(CapTheme.colors.panel)
    ) {
        Image(
            picture.asImageBitmap(),
            contentDescription = null,
            modifier = Modifier.fillMaxSize(),
            alignment = Alignment.TopCenter,
            contentScale = ContentScale.Crop,
        )
        PreviewEdge()
        item.duration?.let { Length(it) }
    }
}

// A picture of a white page would run into the white sheet.
@Composable
private fun BoxScope.PreviewEdge() {
    Box(
        Modifier.matchParentSize()
            .border(1.dp, CapTheme.colors.onCanvas.copy(alpha = 0.1f), PREVIEW_SHAPE)
    )
}

@Composable
private fun BoxScope.Length(length: String) {
    Text(
        length,
        modifier =
            Modifier.align(Alignment.BottomEnd)
                .padding(4.dp)
                .background(Color.Black.copy(alpha = 0.72f), RoundedCornerShape(6.dp))
                .padding(horizontal = 6.dp, vertical = 2.dp),
        style = CapType.label,
        color = Color.White,
    )
}

@Composable
private fun Previews(items: List<SharedItem>) {
    val description = pluralStringResource(R.plurals.share_in_items, items.size, items.size)
    Row(
        Modifier.fillMaxWidth().semantics(mergeDescendants = true) {
            contentDescription = description
        },
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        val shown = items.take(SHOWN)
        shown.forEachIndexed { index, item ->
            Box(
                Modifier.weight(1f)
                    .height(96.dp)
                    .clip(PREVIEW_SHAPE)
                    .background(CapTheme.colors.panel),
                contentAlignment = Alignment.Center,
            ) {
                item.picture?.let {
                    Image(
                        it.asImageBitmap(),
                        contentDescription = null,
                        modifier = Modifier.fillMaxSize(),
                        contentScale = ContentScale.Crop,
                    )
                }
                PreviewEdge()
                val hidden = items.size - SHOWN
                if (index != shown.lastIndex || hidden <= 0) item.duration?.let { Length(it) }
                if (index == shown.lastIndex && hidden > 0) {
                    Box(
                        Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.6f)),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            stringResource(R.string.share_in_more, hidden),
                            style = CapType.control,
                            color = Color.White,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun NameField(model: ShareInModel, enabled: Boolean, modifier: Modifier = Modifier) {
    val label = stringResource(R.string.share_in_name)
    BasicTextField(
        state = model.name,
        modifier = modifier.semantics { contentDescription = label },
        enabled = enabled,
        textStyle = CapType.bodyText.copy(color = CapTheme.colors.onCanvas),
        keyboardOptions =
            KeyboardOptions(
                capitalization = KeyboardCapitalization.Sentences,
                imeAction = ImeAction.Done,
            ),
        lineLimits = TextFieldLineLimits.SingleLine,
        cursorBrush = SolidColor(CapTheme.colors.focus),
        decorator = { field ->
            Box(
                Modifier.fillMaxWidth()
                    .heightIn(min = 52.dp)
                    .background(CapTheme.colors.panel, RoundedCornerShape(14.dp))
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (model.name.text.isEmpty()) {
                    Text(
                        label,
                        Modifier.clearOfCursor(),
                        style = CapType.bodyText,
                        color = CapTheme.colors.onCanvasSecondary,
                    )
                }
                field()
            }
        },
    )
}

@Composable
private fun Folders(model: ShareInModel, onDone: () -> Unit) {
    BackHandler(onBack = onDone)
    CapListGroup(Modifier.selectableGroup()) {
        CapChoiceRow(
            stringResource(R.string.home_title_personal),
            selected = model.folder == null,
            onClick = {
                model.folder = null
                onDone()
            },
        )
        for (folder in model.folders) {
            CapChoiceRow(
                folder.name,
                selected = model.folder?.id == folder.id,
                onClick = {
                    model.folder = folder
                    onDone()
                },
            )
        }
    }
}

@Composable
private fun CapSheetScope.Message(message: Int, action: Int, onAction: () -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(20.dp)) {
        Text(
            stringResource(message),
            style = CapType.bodyText,
            color = CapTheme.colors.onCanvasSecondary,
        )
        CapButton(stringResource(action), onAction, Modifier.fillMaxWidth())
    }
}

private const val SHOWN = 4
private const val NARROWEST = 0.6f
private const val WIDEST = 1.6f
private val PREVIEW_SHAPE = RoundedCornerShape(12.dp)
private val PREVIEW_HEIGHT = 80.dp
