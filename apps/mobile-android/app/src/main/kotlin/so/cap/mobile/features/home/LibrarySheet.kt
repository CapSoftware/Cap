package so.cap.mobile.features.home

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.ModalBottomSheetProperties
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LibrarySheet(
    title: String,
    onDismiss: () -> Unit,
    closeLabel: String = stringResource(R.string.action_cancel),
    working: Boolean = false,
    closeEnabled: Boolean = !working,
    content: @Composable ColumnScope.() -> Unit,
) {
    val busy by rememberUpdatedState(working)
    ModalBottomSheet(
        onDismissRequest = { if (!busy) onDismiss() },
        sheetState =
            rememberBottomSheetState(
                SheetValue.Hidden,
                setOf(SheetValue.Hidden, SheetValue.Expanded),
                confirmValueChange = { it != SheetValue.Hidden || !busy },
            ),
        properties = ModalBottomSheetProperties(shouldDismissOnBackPress = !working),
        containerColor = CapTheme.colors.canvas,
        contentColor = CapTheme.colors.onCanvas,
        dragHandle = null,
    ) {
        Column(
            Modifier.fillMaxWidth().padding(horizontal = CapTheme.compactMargin, vertical = 12.dp)
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    title,
                    modifier = Modifier.weight(1f).semantics { heading() },
                    style = CapType.panelHeading,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                if (working) CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
                TextButton(
                    onClick = onDismiss,
                    enabled = closeEnabled,
                    modifier = Modifier.semantics { contentDescription = closeLabel },
                ) {
                    Text(
                        closeLabel,
                        color =
                            if (closeEnabled) CapTheme.colors.link
                            else CapTheme.colors.onCanvasSecondary,
                        style = CapType.control,
                    )
                }
            }
            Column(
                modifier =
                    Modifier.fillMaxWidth()
                        .weight(1f, fill = false)
                        .verticalScroll(rememberScrollState())
                        .padding(vertical = 8.dp),
                content = content,
            )
        }
    }
}

@Composable
internal fun LibraryAction(
    label: String,
    icon: Int,
    onClick: () -> Unit,
    destructive: Boolean = false,
    chevron: Boolean = false,
) {
    val tint = if (destructive) MaterialTheme.colorScheme.error else CapTheme.colors.onCanvas
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .heightIn(min = 58.dp)
                .clickable(role = Role.Button, onClick = onClick)
                .padding(vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(painterResource(icon), contentDescription = null, tint = tint)
        Text(label, Modifier.weight(1f), style = CapType.control, color = tint)
        if (chevron) LibraryChevron()
    }
    CapHairline()
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LibraryField(
    state: TextFieldState,
    label: String,
    icon: Int,
    keyboardOptions: KeyboardOptions,
    onSubmit: () -> Unit,
    inputTransformation: InputTransformation? = null,
    working: Boolean,
    error: String?,
) {
    val focus = rememberSheetFocus()
    OutlinedTextField(
        state = state,
        modifier =
            Modifier.fillMaxWidth().focusRequester(focus).semantics { contentDescription = label },
        inputTransformation = inputTransformation,
        textStyle = CapType.bodyText,
        keyboardOptions = keyboardOptions,
        onKeyboardAction = { if (!working) onSubmit() },
        lineLimits = TextFieldLineLimits.SingleLine,
        readOnly = working,
        isError = error != null,
        leadingIcon = { Icon(painterResource(icon), contentDescription = null) },
        placeholder = { Text(label, style = CapType.bodyText) },
        colors =
            OutlinedTextFieldDefaults.colors(
                focusedContainerColor = CapTheme.colors.panel,
                unfocusedContainerColor = CapTheme.colors.panel,
                focusedBorderColor = CapTheme.colors.focus,
                unfocusedBorderColor = CapTheme.colors.hairline,
            ),
    )
    if (error != null) SheetError(error)
}
