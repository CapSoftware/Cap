package so.cap.mobile.designsystem

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogWindowProvider
import so.cap.mobile.R

/**
 * One question with one answer. [destructive] is for an answer that cannot be undone: it takes the
 * ink button, because red belongs to time.
 */
@Composable
fun CapAlert(
    title: String,
    confirm: String,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    body: String? = null,
    cancel: String? = stringResource(R.string.action_cancel),
    destructive: Boolean = false,
    confirmEnabled: Boolean = true,
    working: Boolean = false,
    content: (@Composable ColumnScope.() -> Unit)? = null,
) {
    Dialog(onDismissRequest = { if (!working) onDismiss() }) {
        val view = LocalView.current
        val dim = CapTheme.colors.scrim.alpha
        SideEffect { (view.parent as? DialogWindowProvider)?.window?.setDimAmount(dim) }
        val shown = remember { Animatable(0f) }
        LaunchedEffect(Unit) { shown.animateTo(1f, CapMotion.snappy()) }
        CapRaisedTheme {
            val colors = CapTheme.colors
            val shape = RoundedCornerShape(CapTheme.sheetRadius)
            Column(
                modifier =
                    modifier
                        .graphicsLayer {
                            alpha = (shown.value * 2f).coerceIn(0f, 1f)
                            val scale = OPENING_SCALE + (1f - OPENING_SCALE) * shown.value
                            scaleX = scale
                            scaleY = scale
                        }
                        .widthIn(max = 360.dp)
                        .fillMaxWidth()
                        .background(colors.canvas, shape)
                        .then(
                            if (colors.isDark) {
                                Modifier.border(CapTheme.hairline, colors.hairline, shape)
                            } else {
                                Modifier
                            }
                        )
                        .padding(20.dp)
            ) {
                Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())) {
                    Text(
                        text = title,
                        modifier = Modifier.semantics { heading() },
                        color = colors.onCanvas,
                        style = CapType.heading,
                    )
                    if (body != null) {
                        Text(
                            text = body,
                            modifier = Modifier.padding(top = 8.dp),
                            color = colors.onCanvasSecondary,
                            style = CapType.bodyText,
                        )
                    }
                    if (content != null) {
                        Box(Modifier.padding(top = 16.dp)) { Column(content = content) }
                    }
                }
                Answers(Modifier.padding(top = 20.dp)) {
                    if (cancel != null) {
                        CapButton(
                            text = cancel,
                            onClick = onDismiss,
                            style = CapButtonStyle.Quiet,
                            size = CapButtonSize.Medium,
                            enabled = !working,
                        )
                    }
                    CapButton(
                        text = confirm,
                        onClick = onConfirm,
                        style =
                            if (destructive) CapButtonStyle.Destructive else CapButtonStyle.Primary,
                        size = CapButtonSize.Medium,
                        enabled = confirmEnabled,
                        loading = working,
                    )
                }
            }
        }
    }
}

/** Side by side when both fit on one line each, otherwise stacked with the answer on top. */
@Composable
private fun Answers(modifier: Modifier, content: @Composable () -> Unit) {
    Layout(content, modifier.fillMaxWidth()) { measurables, constraints ->
        val gap = 8.dp.roundToPx()
        val width = constraints.maxWidth
        val share = (width - gap * (measurables.size - 1)) / measurables.size
        val beside = measurables.all { it.maxIntrinsicWidth(Constraints.Infinity) <= share }
        val each = if (beside) share else width
        val placeables = measurables.map {
            it.measure(Constraints(minWidth = each, maxWidth = each))
        }
        val height =
            if (beside) placeables.maxOf { it.height }
            else placeables.sumOf { it.height } + gap * (placeables.size - 1)
        layout(width, height) {
            var at = 0
            (if (beside) placeables else placeables.asReversed()).forEach {
                if (beside) it.placeRelative(at, 0) else it.placeRelative(0, at)
                at += gap + if (beside) it.width else it.height
            }
        }
    }
}

private const val OPENING_SCALE = 0.94f
