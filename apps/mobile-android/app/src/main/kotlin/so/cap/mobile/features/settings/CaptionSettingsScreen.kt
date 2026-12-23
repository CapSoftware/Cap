package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.kit.ModelFailure
import so.cap.kit.SpeechCatalogue
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.designsystem.CapTheme

@Composable
fun CaptionSettingsScreen(models: SpeechModels, onBack: (() -> Unit)?) {
    val status by models.status.collectAsState(initial = null)
    val mobileData by models.preferences.mobileData.collectAsState(initial = null)
    val current = status
    val allowed = mobileData
    if (current == null || allowed == null) {
        SettingsPage(stringResource(R.string.settings_captions), onBack) {}
        return
    }
    CaptionSettingsContent(
        status = current,
        mobileData = allowed,
        size = models.model.bytes,
        lighter = models.model == SpeechCatalogue.TINY_EN,
        onDownload = { models.download() },
        onCancel = models::cancel,
        onDelete = { models.delete() },
        onMobileData = models::allowMobileData,
        onBack = onBack,
    )
}

internal fun SpeechModelStatus.Downloading.percent(): Int =
    if (total > 0) (received * 100 / total).coerceIn(0, 100).toInt() else 0

@Composable
fun CaptionSettingsContent(
    status: SpeechModelStatus,
    mobileData: Boolean,
    size: Long,
    lighter: Boolean,
    onDownload: suspend () -> Unit,
    onCancel: () -> Unit,
    onDelete: suspend () -> Unit,
    onMobileData: (Boolean) -> Unit,
    onBack: (() -> Unit)?,
) {
    val scope = rememberCoroutineScope()
    var working by remember { mutableStateOf(false) }
    val run = { action: suspend () -> Unit ->
        if (!working) {
            working = true
            scope.launch {
                try {
                    action()
                } finally {
                    working = false
                }
            }
        }
    }
    val failure = (status as? SpeechModelStatus.Failed)?.failure
    SettingsPage(stringResource(R.string.settings_captions), onBack) {
        SettingsNote(stringResource(R.string.captions_lead))
        SettingsGroup(
            stringResource(R.string.captions_group_model),
            note =
                when (status) {
                    SpeechModelStatus.Unsupported -> stringResource(R.string.captions_unsupported)
                    is SpeechModelStatus.Failed ->
                        stringResource(
                            when (failure) {
                                ModelFailure.HASH,
                                ModelFailure.SIZE -> R.string.captions_model_failed_check
                                ModelFailure.STORAGE -> R.string.settings_captions_storage
                                else -> R.string.captions_model_failed
                            }
                        )
                    else -> null
                },
        ) {
            Column {
                SettingsRow(
                    title = stringResource(R.string.captions_state),
                    value =
                        when (status) {
                            SpeechModelStatus.Ready ->
                                stringResource(R.string.settings_captions_model_ready)
                            SpeechModelStatus.Waiting ->
                                stringResource(R.string.captions_model_waiting)
                            is SpeechModelStatus.Downloading ->
                                if (status.received > 0)
                                    stringResource(
                                        R.string.captions_summary_downloading,
                                        status.percent(),
                                    )
                                else stringResource(R.string.settings_captions_starting)
                            is SpeechModelStatus.Failed ->
                                stringResource(R.string.settings_captions_model_failed)
                            SpeechModelStatus.Absent ->
                                stringResource(R.string.captions_summary_absent)
                            SpeechModelStatus.Unsupported ->
                                stringResource(R.string.captions_summary_unsupported)
                        },
                    modifier = Modifier.testTag("speech-model"),
                )
                if (status is SpeechModelStatus.Downloading) {
                    LinearProgressIndicator(
                        progress = {
                            (status.received.toFloat() / status.total.coerceAtLeast(1)).coerceIn(
                                0f,
                                1f,
                            )
                        },
                        modifier =
                            Modifier.fillMaxWidth()
                                .padding(start = SettingsInset, end = SettingsInset, bottom = 14.dp)
                                .testTag("caption-model-progress"),
                        color = CapTheme.colors.link,
                        trackColor = CapTheme.colors.hairline,
                        gapSize = 0.dp,
                        drawStopIndicator = {},
                    )
                }
            }
            SettingsRow(
                stringResource(R.string.captions_language),
                value = stringResource(R.string.captions_language_value),
            )
            SettingsRow(
                stringResource(R.string.captions_accuracy),
                value =
                    stringResource(
                        if (lighter) R.string.captions_accuracy_tiny
                        else R.string.captions_accuracy_base
                    ),
            )
            if (status == SpeechModelStatus.Ready)
                SettingsRow(stringResource(R.string.captions_size), value = fileSize(size))
            when (status) {
                SpeechModelStatus.Absent ->
                    SettingsAction(
                        stringResource(R.string.captions_download_size, fileSize(size)),
                        enabled = !working,
                    ) {
                        run(onDownload)
                    }
                is SpeechModelStatus.Failed ->
                    SettingsAction(stringResource(R.string.settings_retry), enabled = !working) {
                        run(onDownload)
                    }
                SpeechModelStatus.Waiting,
                is SpeechModelStatus.Downloading ->
                    SettingsAction(
                        stringResource(R.string.settings_captions_cancel),
                        onClick = onCancel,
                    )
                SpeechModelStatus.Ready ->
                    SettingsAction(
                        stringResource(R.string.settings_captions_delete),
                        destructive = true,
                        enabled = !working,
                    ) {
                        run(onDelete)
                    }
                SpeechModelStatus.Unsupported -> Unit
            }
        }
        if (status != SpeechModelStatus.Unsupported) {
            SettingsGroup(stringResource(R.string.captions_group_download)) {
                SettingsSwitch(
                    title = stringResource(R.string.settings_captions_mobile_data),
                    detail = stringResource(R.string.settings_captions_mobile_data_detail),
                    checked = mobileData,
                    modifier = Modifier.testTag("speech-mobile-data"),
                    onChange = onMobileData,
                )
            }
        }
    }
}
