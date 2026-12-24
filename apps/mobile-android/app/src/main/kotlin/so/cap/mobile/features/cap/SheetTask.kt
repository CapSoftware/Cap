package so.cap.mobile.features.cap

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

/**
 * What a sheet was opened to do. The sheet stays until the server has answered: it closes once
 * [isDone], or stays with what was typed and says the [problem].
 */
@Stable
internal class SheetTask(private val scope: CoroutineScope) {
    var isRunning by mutableStateOf(false)
        private set

    var isDone by mutableStateOf(false)
        private set

    var problem by mutableStateOf<CapApiError?>(null)
        private set

    fun run(work: suspend () -> CapApiError?) {
        if (isRunning || isDone) return
        isRunning = true
        problem = null
        scope.launch {
            try {
                problem = work()
                isDone = problem == null
            } finally {
                isRunning = false
            }
        }
    }
}

@Composable
internal fun rememberSheetTask(): SheetTask {
    val scope = rememberCoroutineScope()
    return remember { SheetTask(scope) }
}

/** What went wrong, under the control it went wrong for. */
@Composable
internal fun SheetProblem(message: String?, modifier: Modifier = Modifier) {
    var last by remember { mutableStateOf(message) }
    if (message != null) last = message
    AnimatedVisibility(message != null, modifier) {
        Text(
            last.orEmpty(),
            modifier =
                Modifier.padding(start = 16.dp, top = 8.dp, end = 16.dp).semantics {
                    liveRegion = LiveRegionMode.Polite
                },
            color = CapTheme.colors.warning,
            style = CapType.secondary,
        )
    }
}
