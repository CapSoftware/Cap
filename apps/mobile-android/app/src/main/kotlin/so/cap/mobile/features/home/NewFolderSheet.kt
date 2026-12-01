package so.cap.mobile.features.home

import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.delete
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.ModalBottomSheetProperties
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import so.cap.kit.FolderColor
import so.cap.mobile.R
import so.cap.mobile.app.FolderDraft
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

private const val SELECTED_RING_ALPHA = 0.4f

private val nameLimit = InputTransformation {
    val kept = FolderDraft.keptLength(asCharSequence())
    if (kept < length) delete(kept, length)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun NewFolderSheet(draft: FolderDraft, onSave: () -> Unit, onCancel: () -> Unit) {
    val sheetState =
        rememberBottomSheetState(
            SheetValue.Hidden,
            setOf(SheetValue.Hidden, SheetValue.Expanded),
            confirmValueChange = { it != SheetValue.Hidden || !draft.isSaving },
        )
    ModalBottomSheet(
        onDismissRequest = onCancel,
        sheetState = sheetState,
        properties = ModalBottomSheetProperties(shouldDismissOnBackPress = !draft.isSaving),
    ) {
        Column(modifier = Modifier.fillMaxWidth().padding(horizontal = CapTheme.spacing)) {
            SheetHeader(
                title = stringResource(R.string.folder_new_title),
                confirmLabel = stringResource(R.string.folder_create),
                confirmIcon = R.drawable.ic_check,
                confirmEnabled = draft.name.text.isNotBlank(),
                isWorking = draft.isSaving,
                onCancel = onCancel,
                onConfirm = onSave,
            )
            Column(
                modifier =
                    Modifier.weight(1f, fill = false)
                        .verticalScroll(rememberScrollState())
                        .padding(top = 16.dp, bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                val focus = rememberSheetFocus()
                SheetField(
                    state = draft.name,
                    label = stringResource(R.string.folder_name_label),
                    keyboardOptions =
                        KeyboardOptions(
                            capitalization = KeyboardCapitalization.Sentences,
                            imeAction = ImeAction.Done,
                        ),
                    onSubmit = onSave,
                    modifier = Modifier.focusRequester(focus),
                    inputTransformation = nameLimit,
                )
                Text(
                    text = stringResource(R.string.folder_color_label),
                    modifier = Modifier.semantics { heading() },
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.footnote,
                )
                Row(
                    modifier = Modifier.fillMaxWidth().selectableGroup(),
                    horizontalArrangement =
                        Arrangement.spacedBy(18.dp, Alignment.CenterHorizontally),
                ) {
                    FolderColor.entries.forEach { option ->
                        val selected = draft.color == option
                        val ring =
                            if (selected) {
                                MaterialTheme.colorScheme.onSurface.copy(
                                    alpha = SELECTED_RING_ALPHA
                                )
                            } else {
                                Color.Transparent
                            }
                        Box(
                            modifier =
                                Modifier.size(48.dp)
                                    .clip(CircleShape)
                                    .border(2.dp, ring, CircleShape)
                                    .selectable(
                                        selected = selected,
                                        role = Role.RadioButton,
                                        onClick = { draft.color = option },
                                    )
                                    .semantics { contentDescription = option.displayName },
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_folder),
                                contentDescription = null,
                                modifier = Modifier.size(28.dp),
                                tint = option.tint(),
                            )
                        }
                    }
                }
                draft.error?.let { SheetError(it) }
            }
        }
    }
}
