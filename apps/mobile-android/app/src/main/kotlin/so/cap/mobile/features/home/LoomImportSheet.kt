package so.cap.mobile.features.home

import android.content.ClipboardManager
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import java.net.URI
import java.net.URISyntaxException
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.TonalButton

private const val PASTE_LIMIT = 2048

fun loomImportUrl(input: String): String? {
    val url = SafeUrl.web(input.trim()) ?: return null
    val host =
        try {
            URI(url).host?.lowercase()
        } catch (_: URISyntaxException) {
            null
        } ?: return null
    return url.takeIf { host == "loom.com" || host.endsWith(".loom.com") }
}

@Composable
fun LoomImportSheet(uploads: UploadCenter, onImported: (CapId) -> Unit, onCancel: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val link = rememberTextFieldState()
    val input = link.text.toString()
    val url = remember(input) { loomImportUrl(input) }
    var isImporting by remember { mutableStateOf(false) }
    var error by rememberSaveable(input) { mutableStateOf<String?>(null) }
    val enterALink = stringResource(R.string.loom_error_link)
    val needsPro = stringResource(R.string.loom_error_pro)
    val refused = stringResource(R.string.loom_error_refused)
    val start: () -> Unit = start@{
        if (isImporting) return@start
        if (url == null) {
            error = enterALink
            return@start
        }
        isImporting = true
        error = null
        scope.launch {
            try {
                val id = uploads.importLoom(url)
                if (id != null) onImported(id) else onCancel()
            } catch (failure: CapApiException) {
                error =
                    when (failure.error) {
                        CapApiError.Forbidden -> needsPro
                        CapApiError.BadRequest -> refused
                        else -> failure.error.description
                    }
            } finally {
                isImporting = false
            }
        }
    }
    LibrarySheet(
        title = stringResource(R.string.add_import_loom),
        onDismiss = onCancel,
        working = isImporting,
    ) {
        Text(
            text = stringResource(R.string.loom_link_header),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
            modifier = Modifier.padding(bottom = 8.dp),
        )
        LibraryField(
            state = link,
            label = stringResource(R.string.loom_placeholder),
            icon = CapIcons.Link,
            keyboardOptions =
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.None,
                    autoCorrectEnabled = false,
                    keyboardType = KeyboardType.Uri,
                    imeAction = ImeAction.Go,
                ),
            onSubmit = start,
            working = isImporting,
            error = if (input.isNotBlank() && url == null) enterALink else error,
        )
        if (isImporting) {
            Text(
                stringResource(R.string.library_importing),
                modifier = Modifier.padding(top = 16.dp),
                style = CapType.bodyText,
            )
        } else {
            Text(
                text = stringResource(R.string.loom_footer),
                modifier = Modifier.padding(vertical = 12.dp),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
            )
            val submit =
                if (error != null && url != null) stringResource(R.string.home_try_again)
                else stringResource(R.string.loom_import)
            CapPrimaryButton(
                text = submit,
                onClick = start,
                enabled = url != null,
                modifier = Modifier.fillMaxWidth().semantics { contentDescription = submit },
            )
            TonalButton(
                modifier = Modifier.padding(top = 8.dp),
                onClick = {
                    val clip = context.getSystemService(ClipboardManager::class.java).primaryClip
                    val item = clip?.takeIf { it.itemCount > 0 }?.getItemAt(0)
                    val pasted = item?.text ?: item?.uri?.toString()
                    if (pasted != null) {
                        link.setTextAndPlaceCursorAtEnd(pasted.take(PASTE_LIMIT).toString())
                    } else error = enterALink
                },
            ) {
                Icon(painterResource(CapIcons.Paste), contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text(stringResource(R.string.link_paste))
            }
        }
    }
}
