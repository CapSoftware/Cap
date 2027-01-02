package so.cap.mobile.features.record

import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import so.cap.mobile.designsystem.capGrown
import so.cap.mobile.features.studio.studioPictureKey
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

/** Home shows nothing but the recording until the editor has covered it, and returns behind it. */
@Composable
internal fun studioIsLeaving(state: StudioRecordingState, current: Boolean): Boolean {
    val stopped = state == StudioRecordingState.Saving || state is StudioRecordingState.Saved
    var leaving by remember { mutableStateOf(false) }
    LaunchedEffect(stopped, current) {
        if (stopped) leaving = true else if (current) leaving = false
    }
    return stopped || leaving && !current
}

/** The dial's own circle, which the recording's picture grows out of when its editor opens. */
@Composable
internal fun StudioOpensHere(modifier: Modifier) {
    val ready by StudioRecordingService.ahead.collectAsState()
    var projectId by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(ready) { ready?.let { projectId = it.project.id } }
    (ready?.project?.id ?: projectId)?.let {
        Box(modifier.capGrown(studioPictureKey(it)))
    }
}
