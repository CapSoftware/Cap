package so.cap.mobile.features.settings

import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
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

@Composable
fun ImagePickerControl(
    title: String,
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
    val label = stringResource(R.string.image_picker_change, title)
    val picker =
        rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri: Uri? ->
            if (uri == null) return@rememberLauncherForActivityResult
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
                        toasts.show(failure.description, R.drawable.ic_warning, Toast.Style.Error)
                        return@launch
                    } catch (_: IOException) {
                        toasts.show(
                            ImageEncoder.UNREADABLE,
                            R.drawable.ic_warning,
                            Toast.Style.Error,
                        )
                        return@launch
                    } catch (_: SecurityException) {
                        toasts.show(
                            ImageEncoder.UNREADABLE,
                            R.drawable.ic_warning,
                            Toast.Style.Error,
                        )
                        return@launch
                    }
                onPick(encoded)
            }
        }
    val choose = {
        picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
    }
    val open = { if (hasImage) showingOptions = true else choose() }

    Box(
        modifier =
            Modifier.clickable(enabled = !isWorking, onClick = open).clearAndSetSemantics {
                contentDescription = label
                role = Role.Button
                if (!isWorking) {
                    onClick {
                        open()
                        true
                    }
                }
            }
    ) {
        preview()
        Box(
            modifier =
                Modifier.align(Alignment.BottomEnd)
                    .offset(x = 4.dp, y = 4.dp)
                    .background(MaterialTheme.colorScheme.surfaceContainerHigh, CircleShape)
                    .padding(7.dp)
        ) {
            Icon(
                painter =
                    painterResource(
                        if (isWorking) R.drawable.ic_hourglass else R.drawable.ic_photo_camera
                    ),
                contentDescription = null,
                modifier = Modifier.size(16.dp),
            )
        }
        if (isWorking) {
            Box(
                modifier =
                    Modifier.align(Alignment.Center)
                        .background(MaterialTheme.colorScheme.surfaceContainerHigh, CircleShape)
                        .padding(10.dp)
            ) {
                CircularProgressIndicator(modifier = Modifier.size(20.dp), strokeWidth = 2.dp)
            }
        }
    }

    if (showingOptions) {
        AlertDialog(
            onDismissRequest = { showingOptions = false },
            title = { Text(label) },
            confirmButton = {
                TextButton(
                    onClick = {
                        showingOptions = false
                        choose()
                    }
                ) {
                    Text(stringResource(R.string.image_picker_choose))
                }
                TextButton(
                    onClick = {
                        showingOptions = false
                        onRemove()
                    }
                ) {
                    Text(
                        text = stringResource(R.string.image_picker_remove),
                        color = MaterialTheme.colorScheme.error,
                    )
                }
            },
            dismissButton = {
                TextButton(onClick = { showingOptions = false }) {
                    Text(stringResource(R.string.settings_cancel))
                }
            },
        )
    }
}
