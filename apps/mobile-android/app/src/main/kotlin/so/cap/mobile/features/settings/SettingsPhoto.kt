package so.cap.mobile.features.settings

import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.pictureEdge

@Composable
internal fun SettingsPhoto(
    label: String,
    hasPhoto: Boolean,
    round: Boolean,
    local: ImageBitmap?,
    working: Boolean,
    enabled: Boolean,
    toasts: ToastCenter,
    onUse: (CroppedPhoto) -> Unit,
    onRemove: () -> Unit,
    preview: @Composable () -> Unit,
) {
    var picked by rememberSaveable { mutableStateOf<Uri?>(null) }
    var choosing by remember { mutableStateOf(false) }
    val picker =
        rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) {
            if (it != null) picked = it
        }
    val choose = {
        picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
    }
    val strength by animateFloatAsState(if (working) 0.6f else 1f, CapMotion.fade())
    Box(
        Modifier.fillMaxWidth().padding(top = 4.dp),
        contentAlignment = Alignment.Center,
    ) {
        Box {
            Column(
                Modifier.clip(RoundedCornerShape(24.dp))
                    .clickable(enabled = enabled && !working, role = Role.Button) {
                        if (hasPhoto) choosing = true else choose()
                    }
                    .padding(horizontal = 20.dp, vertical = 8.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Box(Modifier.graphicsLayer { alpha = strength }) {
                    preview()
                    if (local != null) {
                        val shape = if (round) CircleShape else RoundedCornerShape(ICON_PERCENT)
                        Image(
                            local,
                            null,
                            Modifier.matchParentSize().clip(shape).pictureEdge(shape),
                        )
                    }
                }
                Text(
                    label,
                    color =
                        if (enabled) CapTheme.colors.link else CapTheme.colors.onCanvasSecondary,
                    style = CapType.control,
                )
            }
            CapMenu(choosing, { choosing = false }) {
                CapMenuItem(
                    stringResource(R.string.photo_choose),
                    {
                        choosing = false
                        choose()
                    },
                )
                CapMenuItem(
                    stringResource(R.string.photo_remove),
                    {
                        choosing = false
                        onRemove()
                    },
                )
            }
        }
    }
    picked?.let { uri ->
        PhotoCropper(
            uri = uri,
            round = round,
            onUse = {
                picked = null
                onUse(it)
            },
            onFailure = {
                picked = null
                toasts.show(it, style = Toast.Style.Error)
            },
            onCancel = { picked = null },
        )
    }
}

private const val ICON_PERCENT = 28
