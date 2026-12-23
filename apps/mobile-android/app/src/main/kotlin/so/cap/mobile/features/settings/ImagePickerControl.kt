package so.cap.mobile.features.settings

import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.size
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.unit.dp
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.EncodedImage
import so.cap.mobile.R
import so.cap.mobile.app.ImageEncoder
import so.cap.mobile.app.ImageEncodingException
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun ImagePickerControl(
    title: String,
    label: String,
    hasImage: Boolean,
    isWorking: Boolean,
    toasts: ToastCenter,
    onPick: (EncodedImage) -> Unit,
    onRemove: () -> Unit,
    preview: @Composable () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var showingOptions by rememberSaveable { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    var encoding by remember { mutableStateOf(false) }
    val busy = isWorking || encoding
    val picker =
        rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri: Uri? ->
            if (uri == null || busy) return@rememberLauncherForActivityResult
            encoding = true
            scope.launch {
                val encoded =
                    try {
                        withContext(Dispatchers.Default) {
                            val data =
                                context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                                    ?: throw ImageEncodingException(ImageEncoder.UNREADABLE)
                            ImageEncoder.encodeForUpload(data)
                        }
                    } catch (failure: ImageEncodingException) {
                        toasts.show(failure.description, CapIcons.Warning, Toast.Style.Error)
                        return@launch
                    } catch (_: IOException) {
                        toasts.show(
                            ImageEncoder.UNREADABLE,
                            CapIcons.Warning,
                            Toast.Style.Error,
                        )
                        return@launch
                    } catch (_: SecurityException) {
                        toasts.show(
                            ImageEncoder.UNREADABLE,
                            CapIcons.Warning,
                            Toast.Style.Error,
                        )
                        return@launch
                    } finally {
                        encoding = false
                    }
                onPick(encoded)
            }
        }
    val choose = {
        picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
    }
    Column(
        Modifier.clickable(enabled = !busy, role = Role.Button) {
            focus.clearFocus()
            showingOptions = true
        },
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        preview()
        if (busy)
            CircularProgressIndicator(
                Modifier.size(24.dp),
                color = CapTheme.colors.link,
                strokeWidth = 2.dp,
            )
        else
            Text(
                label,
                Modifier.heightIn(min = 36.dp),
                color = CapTheme.colors.link,
                style = CapType.control,
            )
    }
    if (showingOptions && !busy) {
        SettingsSheet(title, { showingOptions = false }) {
            SettingsLink(
                stringResource(
                    if (hasImage) R.string.image_picker_replace else R.string.image_picker_choose
                ),
                if (hasImage) CapIcons.Image else CapIcons.PhotoCamera,
            ) {
                showingOptions = false
                choose()
            }
            if (hasImage) {
                SettingsLink(
                    stringResource(R.string.image_picker_remove),
                    CapIcons.Delete,
                    destructive = true,
                ) {
                    showingOptions = false
                    onRemove()
                }
            } else SettingsNote(stringResource(R.string.image_picker_hint))
        }
    }
}
