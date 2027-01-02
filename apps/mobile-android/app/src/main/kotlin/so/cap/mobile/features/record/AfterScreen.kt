package so.cap.mobile.features.record

import androidx.activity.compose.BackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import so.cap.mobile.app.RecordingCoordinator

/** A finished recording over any screen that isn't the recorder, which shows its own. */
@Composable
fun AfterScreen(
    coordinator: RecordingCoordinator,
    onClose: () -> Unit,
    onOpenCap: (String) -> Unit,
    onRecordAnother: () -> Unit,
    onDiscardFailedRecording: (jobId: String) -> Unit,
) {
    val item = coordinator.afterItem()
    BackHandler(enabled = item != null, onBack = onClose)
    if (item == null) return
    key(item.jobId) {
        val dial = remember { DialState(0) }
        val result =
            rememberResult(
                item,
                coordinator,
                dial,
                onOpenCap,
                onRecordAnother,
                onDiscardFailedRecording,
            )
        val modes = remember { listOf(RecorderDialMode("", "", "", enabled = false)) }
        RecorderHome(
            modes = modes,
            mode = "",
            onMode = {},
            phase = RecorderVisualPhase.After,
            form = result.form,
            clock = result.clock,
            words = DialWords(null, ""),
            primary = result.primary,
            choices = result.choices,
            header = remember(onClose) { RecorderHeader(null, "", {}, {}, onClose) },
            picture = result.picture,
            pictureAspect = result.aspect,
            info = result.info,
            dial = dial,
        )
    }
}
