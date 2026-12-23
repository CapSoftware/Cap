package so.cap.mobile.features.settings

import android.text.format.Formatter
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.kit.ModelFailure
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapSecondaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun CaptionSettingsSummary(models: SpeechModels, onOpen: () -> Unit) {
    val status by models.status.collectAsState(initial = null)
    SettingsLink(
        label = stringResource(R.string.settings_captions),
        icon = CapIcons.Captions,
        detail =
            when (val current = status) {
                is SpeechModelStatus.Downloading -> downloadLabel(current)
                is SpeechModelStatus.Failed -> stringResource(R.string.captions_model_failed)
                SpeechModelStatus.Waiting -> stringResource(R.string.captions_model_waiting)
                SpeechModelStatus.Unsupported -> stringResource(R.string.captions_unsupported)
                else -> null
            },
        onClick = onOpen,
    )
}

@Composable
fun CaptionSettingsScreen(models: SpeechModels, onBack: () -> Unit) {
    val status by models.status.collectAsState(initial = null)
    val mobileData by models.preferences.mobileData.collectAsState(initial = null)
    val current = status
    val allowed = mobileData
    if (current == null || allowed == null) {
        SettingsPage(stringResource(R.string.settings_captions), onBack) { SettingsLoading() }
        return
    }
    CaptionSettingsContent(
        status = current,
        mobileData = allowed,
        size = models.model.bytes,
        onDownload = { models.download() },
        onCancel = models::cancel,
        onDelete = { models.delete() },
        onMobileData = models::allowMobileData,
        onBack = onBack,
    )
}

@Composable
private fun downloadLabel(status: SpeechModelStatus.Downloading): String =
    if (status.total > 0) {
        stringResource(
            R.string.captions_model_downloading,
            (status.received * 100 / status.total).coerceIn(0, 100).toInt(),
        )
    } else stringResource(R.string.settings_captions_starting)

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
    var removing by remember(status) { mutableStateOf(false) }
    var working by remember { mutableStateOf(false) }
    SettingsPage(stringResource(R.string.settings_captions), onBack) {
        SettingsHeading(stringResource(R.string.settings_captions_title))
        SettingsNote(stringResource(R.string.settings_captions_intro, megabytes))
        Spacer(Modifier.height(28.dp))
        Row(
            Modifier.fillMaxWidth().testTag("speech-model").padding(vertical = 16.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                stringResource(R.string.settings_captions_model),
                Modifier.weight(1f),
                style = CapType.control,
            )
            SettingsNote(
                when (status) {
                    SpeechModelStatus.Ready ->
                        stringResource(R.string.settings_captions_model_ready)
                    SpeechModelStatus.Waiting -> stringResource(R.string.captions_model_waiting)
                    is SpeechModelStatus.Downloading -> downloadLabel(status)
                    is SpeechModelStatus.Failed ->
                        stringResource(R.string.settings_captions_model_failed)
                    SpeechModelStatus.Absent ->
                        stringResource(R.string.settings_captions_model_absent)
                    SpeechModelStatus.Unsupported ->
                        stringResource(R.string.settings_captions_model_unsupported)
                },
                Modifier.weight(1f, fill = false),
            )
        }
        if (status is SpeechModelStatus.Downloading && status.total > 0) {
            LinearProgressIndicator(
                progress = { (status.received.toFloat() / status.total).coerceIn(0f, 1f) },
                modifier = Modifier.fillMaxWidth().testTag("caption-model-progress"),
                color = CapTheme.colors.link,
                trackColor = CapTheme.colors.hairline,
            )
            Spacer(Modifier.height(16.dp))
        }
        when (status) {
            SpeechModelStatus.Ready -> {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Icon(
                        painterResource(CapIcons.Check),
                        null,
                        Modifier.size(22.dp),
                        tint = CapTheme.colors.link,
                    )
                    Text(
                        stringResource(R.string.settings_captions_offline),
                        color = CapTheme.colors.link,
                        style = CapType.control,
                    )
                }
            }
            SpeechModelStatus.Waiting,
            is SpeechModelStatus.Downloading ->
                CapSecondaryButton(
                    stringResource(R.string.settings_captions_cancel),
                    onCancel,
                    Modifier.fillMaxWidth(),
                )
            SpeechModelStatus.Unsupported ->
                SettingsNote(stringResource(R.string.captions_unsupported))
            else -> {
                if (status is SpeechModelStatus.Failed) {
                    SettingsError(
                        stringResource(
                            when (status.failure) {
                                ModelFailure.HASH,
                                ModelFailure.SIZE -> R.string.captions_model_failed_check
                                ModelFailure.STORAGE -> R.string.settings_captions_storage
                                else -> R.string.captions_model_failed
                            }
                        )
                    )
                    Spacer(Modifier.height(16.dp))
                }
                CapSecondaryButton(
                    text =
                        stringResource(
                            if (status is SpeechModelStatus.Failed) R.string.settings_retry
                            else R.string.captions_model_download
                        ),
                    onClick = {
                        working = true
                        scope.launch {
                            try {
                                onDownload()
                            } finally {
                                working = false
                            }
                        }
                    },
                    enabled = !working,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }
        if (status != SpeechModelStatus.Unsupported) {
            Spacer(Modifier.height(24.dp))
            SettingsToggle(
                label = stringResource(R.string.settings_captions_mobile_data),
                detail = stringResource(R.string.settings_captions_mobile_data_detail),
                icon = CapIcons.Phone,
                checked = mobileData,
                modifier = Modifier.testTag("speech-mobile-data"),
                onChange = onMobileData,
            )
            SettingsNote(
                stringResource(R.string.settings_captions_footer),
                Modifier.padding(top = 16.dp),
            )
        }
        if (status == SpeechModelStatus.Ready) {
            DestructiveAction(stringResource(R.string.settings_captions_delete)) {
                if (!working) removing = true
            }
        }
    }
    if (removing) {
        SettingsSheet(
            stringResource(R.string.settings_captions_delete_title),
            { removing = false },
        ) {
            SettingsNote(stringResource(R.string.settings_captions_delete_detail))
            CapPrimaryButton(
                stringResource(R.string.settings_captions_keep),
                { removing = false },
                Modifier.fillMaxWidth(),
            )
            DestructiveAction(stringResource(R.string.settings_captions_delete)) {
                removing = false
                working = true
                scope.launch {
                    try {
                        onDelete()
                    } finally {
                        working = false
                    }
                }
            }
        }
    }
}
