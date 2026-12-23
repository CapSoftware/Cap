package so.cap.mobile.features.home

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import so.cap.kit.ShareLinkParser
import so.cap.kit.ShareTarget
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun OpenLinkSheet(onOpen: (ShareTarget) -> Unit, onCancel: () -> Unit) {
    val context = LocalContext.current
    val link = rememberTextFieldState()
    val input = link.text.toString()
    var refused by rememberSaveable { mutableStateOf<String?>(null) }
    val open = {
        val target = ShareLinkParser.targetFromUserInput(link.text.toString())
        if (target == null) refused = link.text.toString() else onOpen(target)
    }
    LibrarySheet(title = stringResource(R.string.add_open_link), onDismiss = onCancel) {
        LibraryField(
            state = link,
            label = stringResource(R.string.link_placeholder),
            icon = CapIcons.Link,
            keyboardOptions =
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.None,
                    autoCorrectEnabled = false,
                    keyboardType = KeyboardType.Uri,
                    imeAction = ImeAction.Go,
                ),
            onSubmit = open,
            working = false,
            error = if (refused == input) stringResource(R.string.link_error) else null,
        )
        Text(
            stringResource(R.string.link_footer),
            Modifier.padding(vertical = 12.dp),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
        )
        CapButton(
            stringResource(R.string.link_open),
            open,
            Modifier.fillMaxWidth(),
            enabled = input.isNotBlank(),
        )
        CapButton(
            stringResource(R.string.link_paste),
            {
                pastedText(context)?.let {
                    link.setTextAndPlaceCursorAtEnd(it)
                    open()
                }
            },
            Modifier.fillMaxWidth().padding(top = 8.dp),
            style = CapButtonStyle.Quiet,
        )
    }
}
