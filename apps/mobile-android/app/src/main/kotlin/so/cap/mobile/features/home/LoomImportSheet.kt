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
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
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
import java.net.URI
import java.net.URISyntaxException
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.UploadCenter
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

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LoomImportSheet(uploads: UploadCenter, onImported: (CapId) -> Unit, onCancel: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val link = rememberTextFieldState()
    var isImporting by remember { mutableStateOf(false) }
    var error by rememberSaveable { mutableStateOf<String?>(null) }
    val enterALink = stringResource(R.string.loom_error_link)
    val needsPro = stringResource(R.string.loom_error_pro)
    val refused = stringResource(R.string.loom_error_refused)
    val start = start@{
        val url = loomImportUrl(link.text.toString())
        if (url == null || isImporting) {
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
        Unit
    }
    ModalBottomSheet(
        onDismissRequest = { if (!isImporting) onCancel() },
        sheetState =
            rememberBottomSheetState(
                SheetValue.Hidden,
                setOf(SheetValue.Hidden, SheetValue.Expanded),
            ),
    ) {
        Column(modifier = Modifier.fillMaxWidth().padding(horizontal = CapTheme.spacing)) {
            SheetHeader(
                title = stringResource(R.string.add_import_loom),
                confirmLabel = stringResource(R.string.loom_import),
                confirmIcon = R.drawable.ic_download,
                confirmEnabled = loomImportUrl(link.text.toString()) != null,
                isWorking = isImporting,
                onCancel = onCancel,
                onConfirm = start,
            )
            Column(
                modifier =
                    Modifier.weight(1f, fill = false)
                        .verticalScroll(rememberScrollState())
                        .padding(top = 16.dp, bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                Text(
                    text = stringResource(R.string.loom_link_header),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.footnote,
                )
                val focus = rememberSheetFocus()
                SheetField(
                    state = link,
                    label = stringResource(R.string.loom_placeholder),
                    keyboardOptions =
                        KeyboardOptions(
                            capitalization = KeyboardCapitalization.None,
                            autoCorrectEnabled = false,
                            keyboardType = KeyboardType.Uri,
                            imeAction = ImeAction.Go,
                        ),
                    onSubmit = start,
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
                        }
                    }
                ) {
                    Icon(painterResource(R.drawable.ic_content_paste), contentDescription = null)
                    Spacer(Modifier.width(8.dp))
                    Text(stringResource(R.string.link_paste))
                }
                Text(
                    text = stringResource(R.string.loom_footer),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.footnote,
                )
                error?.let { SheetError(it) }
            }
        }
    }
}
