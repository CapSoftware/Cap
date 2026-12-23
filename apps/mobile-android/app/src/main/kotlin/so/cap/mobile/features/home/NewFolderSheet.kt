package so.cap.mobile.features.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.delete
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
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
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

private val nameLimit = InputTransformation {
    val kept = FolderDraft.keptLength(asCharSequence())
    if (kept < length) delete(kept, length)
}

@Composable
fun NewFolderSheet(draft: FolderDraft, onSave: () -> Unit, onCancel: () -> Unit) {
    LibrarySheet(
        title = stringResource(R.string.folder_new_title),
        onDismiss = onCancel,
        working = draft.isSaving,
        closeEnabled = true,
    ) {
        val label = stringResource(R.string.folder_name_label)
        Text(
            label,
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
            modifier = Modifier.padding(bottom = 8.dp),
        )
        LibraryField(
            state = draft.name,
            label = label,
            icon = CapIcons.Folder,
            keyboardOptions =
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.Sentences,
                    imeAction = ImeAction.Done,
                ),
            onSubmit = onSave,
            inputTransformation = nameLimit,
            working = draft.isSaving,
            error = draft.error,
        )
        Text(
            text = stringResource(R.string.folder_color_label),
            modifier = Modifier.padding(top = 16.dp, bottom = 8.dp).semantics { heading() },
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
        )
        Row(
            modifier = Modifier.fillMaxWidth().selectableGroup(),
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            FolderColor.entries.forEach { option ->
                val selected = draft.color == option
                Box(
                    modifier =
                        Modifier.size(CapTheme.touchTarget)
                            .clip(CircleShape)
                            .border(
                                2.dp,
                                if (selected) CapTheme.colors.focus else Color.Transparent,
                                CircleShape,
                            )
                            .selectable(
                                selected = selected,
                                enabled = !draft.isSaving,
                                role = Role.RadioButton,
                                onClick = { draft.color = option },
                            )
                            .semantics { contentDescription = option.displayName },
                    contentAlignment = Alignment.Center,
                ) {
                    Box(Modifier.size(34.dp).background(option.tint(), CircleShape))
                    if (selected) {
                        Icon(
                            painter = painterResource(CapIcons.Check),
                            contentDescription = null,
                            modifier =
                                Modifier.size(18.dp)
                                    .background(CapTheme.colors.canvas, CircleShape)
                                    .padding(2.dp),
                            tint = CapTheme.colors.onCanvas,
                        )
                    }
                }
            }
        }
        if (!draft.isSaving) {
            val create = stringResource(R.string.folder_create)
            CapPrimaryButton(
                text = stringResource(R.string.library_create_folder),
                onClick = onSave,
                enabled = draft.name.text.isNotBlank(),
                modifier =
                    Modifier.padding(top = 20.dp).fillMaxWidth().semantics {
                        contentDescription = create
                    },
            )
        }
    }
}
