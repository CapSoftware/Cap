package so.cap.mobile.features.auth

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.LinearOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import so.cap.mobile.app.online
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.auth.SignInModel.Step

@Composable
fun SignInScreen(model: SignInModel, notice: String?, onProvider: (String) -> Unit) {
    val context = LocalContext.current
    LaunchedEffect(model) { model.loadConfig() }
    LaunchedEffect(model, context) { context.online().collect(model::noteOnline) }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { model.noteResumed() }
    val beside = roomForTheHeroBeside()
    Surface(modifier = Modifier.fillMaxSize(), color = CapTheme.colors.canvas) {
        Row {
            if (beside) HeroBesideSignIn(Modifier.weight(1f))
            SignInStep(model, notice, beside, onProvider, Modifier.weight(1f))
        }
    }
}

@Composable
private fun SignInStep(
    model: SignInModel,
    notice: String?,
    beside: Boolean,
    onProvider: (String) -> Unit,
    modifier: Modifier,
) {
    AnimatedContent(
        modifier = modifier.clipToBounds(),
        targetState = model.step == Step.Start,
        transitionSpec = {
            val towards = if (targetState) -1 else 1
            arriving + slideInHorizontally(CapMotion.smooth()) { it / 10 * towards } togetherWith
                leaving + slideOutHorizontally(CapMotion.smooth()) { -it / 10 * towards }
        },
        label = "sign-in step",
    ) { start ->
        if (start) StartScreen(model, notice, beside, onProvider)
        else AddressScreen(model, onProvider)
    }
}

/** A wide tablet has room for what Cap does and the way in, side by side. */
@Composable
private fun roomForTheHeroBeside(): Boolean {
    val density = LocalDensity.current
    val window = LocalWindowInfo.current.containerSize
    return window.width > window.height && with(density) { window.width.toDp() } >= 840.dp
}

/** Two texts in one place read as a smudge when they cross, so one leaves before the other. */
internal fun takingTurns() = arriving togetherWith leaving

private const val LEAVE_MILLIS = 90
private val leaving = fadeOut(tween(LEAVE_MILLIS))
private val arriving = fadeIn(tween(160, delayMillis = LEAVE_MILLIS / 2, LinearOutSlowInEasing))
