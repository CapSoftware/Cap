package so.cap.mobile.features.settings

import android.text.format.Formatter
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.kit.ModelFailure
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun CaptionSettingsScreen(models: SpeechModels, onBack: () -> Unit) {
    val status by models.status.collectAsState(SpeechModelStatus.Absent)
    val mobileData by models.preferences.mobileData.collectAsState(false)
    CaptionSettingsContent(
        status = status,
        mobileData = mobileData,
        size = models.model.bytes,
        onDownload = { models.download() },
        onCancel = models::cancel,
        onDelete = { models.delete() },
        onMobileData = models::allowMobileData,
        onBack = onBack,
    )
}

@Composable
fun CaptionSettingsContent(
    status: SpeechModelStatus,
    mobileData: Boolean,
    size: Long,
    onDownload: suspend () -> Unit,
    onCancel: () -> Unit,
    onDelete: suspend () -> Unit,
    onMobileData: (Boolean) -> Unit,
    onBack: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val megabytes = Formatter.formatShortFileSize(LocalContext.current, size)
    SettingsPage(title = stringResource(R.string.settings_captions_title), onBack = onBack) {
        SettingsSection(footer = stringResource(R.string.settings_captions_footer)) {
            SettingsRow(
                icon = R.drawable.ic_closed_caption,
                label = stringResource(R.string.settings_captions_model),
                detail =
                    when (status) {
                        SpeechModelStatus.Ready ->
                            stringResource(R.string.settings_captions_model_ready, megabytes)
                        SpeechModelStatus.Waiting -> stringResource(R.string.captions_model_waiting)
                        is SpeechModelStatus.Downloading ->
                            stringResource(
                                R.string.captions_model_downloading,
                                (status.received * 100 / status.total).toInt(),
                            )
                        is SpeechModelStatus.Failed ->
                            stringResource(
                                if (status.failure == ModelFailure.HASH)
                                    R.string.captions_model_failed_check
                                else R.string.captions_model_failed
                            )
                        SpeechModelStatus.Absent ->
                            stringResource(R.string.settings_captions_model_absent, megabytes)
                        SpeechModelStatus.Unsupported ->
                            stringResource(R.string.captions_unsupported)
                    },
                modifier = Modifier.testTag("speech-model"),
            ) {
                when (status) {
                    SpeechModelStatus.Ready ->
                        TextButton(onClick = { scope.launch { onDelete() } }) {
                            Text(
                                stringResource(R.string.settings_captions_delete),
                                color = CapTheme.colors.warning,
                            )
                        }
                    SpeechModelStatus.Waiting,
                    is SpeechModelStatus.Downloading ->
                        TextButton(onClick = onCancel) {
                            Text(stringResource(R.string.captions_cancel))
                        }
                    SpeechModelStatus.Unsupported -> Unit
                    else ->
                        TextButton(onClick = { scope.launch { onDownload() } }) {
                            Text(stringResource(R.string.settings_captions_download))
                        }
                }
            }
            Row(
                modifier =
                    Modifier.fillMaxWidth()
                        .defaultMinSize(minHeight = 52.dp)
                        .toggleable(
                            value = mobileData,
                            role = Role.Switch,
                            onValueChange = onMobileData,
                        )
                        .padding(horizontal = 16.dp, vertical = 10.dp)
                        .testTag("speech-mobile-data"),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        stringResource(R.string.settings_captions_mobile_data),
                        style = CapType.body,
                    )
                    Text(
                        stringResource(R.string.settings_captions_mobile_data_detail),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = CapType.caption,
                    )
                }
                Switch(checked = mobileData, onCheckedChange = null)
            }
        }
    }
}
