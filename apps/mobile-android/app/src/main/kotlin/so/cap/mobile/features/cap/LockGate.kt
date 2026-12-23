package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.drop
import so.cap.kit.CapApiError
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun PasswordGate(model: CapDetailModel) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val password = rememberTextFieldState()
    val focus = remember { FocusRequester() }
    val turn = remember { Animatable(0f) }
    val shake = remember { Animatable(0f) }
    val canSubmit = password.text.isNotBlank() && !model.isUnlocking
    LaunchedEffect(Unit) { focus.requestFocus() }
    LaunchedEffect(password) {
        snapshotFlow { password.text.length }
            .drop(1)
            .collectLatest { length ->
                haptics.tick()
                turn.animateTo(length * NOTCH, CapMotion.bouncy())
            }
    }
    LaunchedEffect(model.unlockError) {
        if (model.unlockError != null) {
            haptics.reject()
            shake.animateTo(0f, CapMotion.bouncy(), initialVelocity = SHAKE)
        }
    }
    LaunchedEffect(model.isUnlocking) {
        if (model.isUnlocking) {
            turn.animateTo(
                turn.value + 360f,
                infiniteRepeatable(tween(SPIN_MILLIS, easing = LinearEasing)),
            )
        } else {
            turn.animateTo(password.text.length * NOTCH, CapMotion.smooth())
        }
    }
    val submit = { if (canSubmit) model.unlock(password.text.toString()) }
    BoxWithConstraints(
        Modifier.fillMaxSize().background(colors.viewer).imePadding(),
        contentAlignment = Alignment.Center,
    ) {
        val dial =
            when {
                maxHeight < 420.dp -> 0.dp
                maxHeight < 560.dp -> 104.dp
                else -> 168.dp
            }
        Column(
            Modifier.widthIn(max = 420.dp)
                .fillMaxWidth()
                .heightIn(min = maxHeight)
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 24.dp, vertical = 20.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            if (dial > 0.dp) {
                Canvas(
                    Modifier.size(dial).graphicsLayer {
                        translationX = shake.value.dp.toPx()
                    }
                ) {
                    drawLockDial(turn.value, colors.selectedTray, colors.tray)
                }
            }
            Text(
                stringResource(R.string.cap_password_title),
                modifier =
                    Modifier.padding(top = if (dial > 0.dp) 24.dp else 0.dp).semantics {
                        heading()
                    },
                color = Color.White,
                style = CapType.panelHeading,
                textAlign = TextAlign.Center,
            )
            Text(
                stringResource(R.string.cap_password_message),
                modifier = Modifier.padding(top = 6.dp, bottom = 20.dp),
                color = Color.White.copy(alpha = 0.76f),
                style = CapType.bodyText,
                textAlign = TextAlign.Center,
            )
            PasswordField(
                password = password,
                label = stringResource(R.string.cap_password_label),
                contentType = ContentType.Password,
                imeAction = ImeAction.Go,
                modifier = Modifier.focusRequester(focus),
                onViewer = true,
                onSubmit = { submit() },
            )
            model.unlockError?.let { UnlockError(it) }
            CapPrimaryButton(
                onClick = { submit() },
                enabled = canSubmit,
                modifier = Modifier.fillMaxWidth().padding(top = 12.dp),
            ) {
                if (model.isUnlocking) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(20.dp).clearAndSetSemantics {},
                        color = LocalContentColor.current,
                        strokeWidth = 2.dp,
                    )
                }
                Text(stringResource(R.string.cap_password_watch), style = CapType.control)
            }
        }
    }
}

@Composable
private fun UnlockError(error: CapApiError) {
    val message =
        when (error) {
            CapApiError.Forbidden -> stringResource(R.string.cap_password_wrong)
            CapApiError.BadRequest -> stringResource(R.string.cap_password_too_many)
            else -> error.description
        }
    val label = stringResource(R.string.error_text_label, message)
    Text(
        message,
        color = Color.White,
        style = CapType.bodyText,
        modifier =
            Modifier.fillMaxWidth().padding(top = 10.dp).clearAndSetSemantics {
                contentDescription = label
                liveRegion = LiveRegionMode.Polite
            },
    )
}

private fun DrawScope.drawLockDial(turn: Float, rim: Color, face: Color) {
    val radius = size.minDimension / 2
    val unit = radius / 84f
    drawCircle(face, radius)
    drawCircle(rim, radius - unit, style = Stroke(2f * unit))
    rotate(turn) {
        for (index in 0 until TICKS) {
            val tall = index % TICKS_PER_NOTCH == 0
            rotate(index * 360f / TICKS) {
                drawLine(
                    Color.White.copy(alpha = if (tall) 0.92f else 0.38f),
                    Offset(center.x, center.y - radius + 9f * unit),
                    Offset(center.x, center.y - radius + (if (tall) 23f else 16f) * unit),
                    (if (tall) 2.4f else 1.4f) * unit,
                    StrokeCap.Round,
                )
            }
        }
        val knob = 46f * unit
        drawCircle(
            Brush.verticalGradient(
                listOf(rim, face),
                startY = center.y - knob,
                endY = center.y + knob,
            ),
            knob,
        )
        drawCircle(Color.White.copy(alpha = 0.16f), knob, style = Stroke(1.2f * unit))
        drawLine(
            Color.White,
            Offset(center.x, center.y - knob + 8f * unit),
            Offset(center.x, center.y - knob + 22f * unit),
            4f * unit,
            StrokeCap.Round,
        )
    }
}

private const val TICKS = 60
private const val TICKS_PER_NOTCH = 5
private const val NOTCH = 30f
private const val SHAKE = 900f
private const val SPIN_MILLIS = 1400
