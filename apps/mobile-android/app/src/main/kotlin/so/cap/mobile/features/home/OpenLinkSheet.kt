package so.cap.mobile.features.home

import android.content.ClipboardManager
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import so.cap.kit.ShareLinkParser
import so.cap.kit.ShareTarget
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.TonalButton

private const val PASTE_LIMIT = 2048

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun OpenLinkSheet(onOpen: (ShareTarget) -> Unit, onCancel: () -> Unit) {
    val context = LocalContext.current
    val link = rememberTextFieldState()
    var notALink by rememberSaveable { mutableStateOf(false) }
    val open = {
        val target = ShareLinkParser.targetFromUserInput(link.text.toString())
        if (target == null) notALink = true else onOpen(target)
    }
    ModalBottomSheet(
        onDismissRequest = onCancel,
        sheetState =
            rememberBottomSheetState(
                SheetValue.Hidden,
                setOf(SheetValue.Hidden, SheetValue.Expanded),
            ),
    ) {
        Column(modifier = Modifier.fillMaxWidth().padding(horizontal = CapTheme.spacing)) {
            SheetHeader(
                title = stringResource(R.string.add_open_link),
                confirmLabel = stringResource(R.string.link_open),
                confirmIcon = CapIcons.Forward,
                confirmEnabled = link.text.isNotBlank(),
                isWorking = false,
                onCancel = onCancel,
                onConfirm = open,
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
                    state = link,
                    label = stringResource(R.string.link_placeholder),
                    keyboardOptions =
                        KeyboardOptions(
                            capitalization = KeyboardCapitalization.None,
                            autoCorrectEnabled = false,
                            keyboardType = KeyboardType.Uri,
                            imeAction = ImeAction.Go,
                        ),
                    onSubmit = open,
                    modifier = Modifier.focusRequester(focus),
                )
                TonalButton(
                    onClick = {
                        val clip =
                            context.getSystemService(ClipboardManager::class.java).primaryClip
                        val item = clip?.takeIf { it.itemCount > 0 }?.getItemAt(0)
                        val pasted = item?.text ?: item?.uri?.toString()
                        if (pasted != null) {
                            link.setTextAndPlaceCursorAtEnd(pasted.take(PASTE_LIMIT).toString())
                            open()
                        }
                    }
                ) {
                    Icon(painterResource(CapIcons.Paste), contentDescription = null)
                    Spacer(Modifier.width(8.dp))
                    Text(stringResource(R.string.link_paste))
                }
                Text(
                    text = stringResource(R.string.link_footer),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.caption,
                )
                if (notALink) SheetError(stringResource(R.string.link_error))
            }
        }
    }
}
