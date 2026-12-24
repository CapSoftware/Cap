package so.cap.mobile.designsystem

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

/**
 * Asks before something that can't be undone. [body] says what happens in one sentence and [act]
 * names it by its verb. Everything else is the same each time: the act is the ink button, because
 * blue is for going on and red belongs to time, and Cancel is below it, nearest the thumb.
 *
 * It closes and then acts. An act that can fail passes [staysOpen], so the sheet can show that it
 * [isActing] and say the [problem], and is closed by whoever opened it.
 */
@Composable
fun CapConfirm(
    title: String,
    body: String,
    act: String,
    onAct: () -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    staysOpen: Boolean = false,
    isActing: Boolean = false,
    problem: String? = null,
) {
    val haptics = rememberCapHaptics()
    Question(
        title,
        body,
        stringResource(R.string.action_cancel),
        onDismiss,
        modifier,
        canLeave = !isActing,
        problem = problem,
    ) {
        CapButton(
            act,
            {
                haptics.confirm()
                if (staysOpen) onAct() else close(onAct)
            },
            Modifier.fillMaxWidth().testTag("confirm-act"),
            style = CapButtonStyle.Destructive,
            loading = isActing,
        )
    }
}

/** Says why something can't be done now. The same sheet as [CapConfirm], with nothing to choose. */
@Composable
fun CapNotice(title: String, body: String, onDismiss: () -> Unit, modifier: Modifier = Modifier) {
    Question(title, body, stringResource(R.string.action_ok), onDismiss, modifier)
}

@Composable
private fun Question(
    title: String,
    body: String,
    leave: String,
    onDismiss: () -> Unit,
    modifier: Modifier,
    canLeave: Boolean = true,
    problem: String? = null,
    act: (@Composable CapSheetScope.() -> Unit)? = null,
) {
    CapSheet(onDismiss, modifier, title = title, dismissible = canLeave, closeLabel = null) {
        val sheet = this
        Text(body, color = CapTheme.colors.onCanvasSecondary, style = CapType.bodyText)
        if (problem != null) {
            Text(
                problem,
                Modifier.padding(top = 12.dp).semantics { liveRegion = LiveRegionMode.Polite },
                color = CapTheme.colors.warning,
                style = CapType.secondary,
            )
        }
        Column(Modifier.padding(top = 24.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (act != null) sheet.act()
            CapButton(
                leave,
                { sheet.close() },
                Modifier.fillMaxWidth().testTag("confirm-leave"),
                style = CapButtonStyle.Quiet,
                enabled = canLeave,
            )
        }
    }
}
