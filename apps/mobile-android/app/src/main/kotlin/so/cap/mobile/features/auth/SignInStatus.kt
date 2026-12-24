package so.cap.mobile.features.auth

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntOffset
import kotlin.math.roundToInt
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.features.auth.SignInModel.Activity

internal data class SignInStatus(
    val text: String,
    val problem: Boolean = false,
    val tries: Int = 0,
)

@Composable
internal fun startStatus(model: SignInModel, notice: String?): SignInStatus? {
    val last =
        when (model.lastMethod?.takeIf(model.config::offers)) {
            SignInModel.GOOGLE -> R.string.sign_in_last_google
            SignInModel.SSO -> R.string.sign_in_last_sso
            SignInModel.EMAIL -> R.string.sign_in_last_email
            else -> null
        }
    return addressStatus(model)
        ?: notice?.let { SignInStatus(it) }
        ?: last?.let { SignInStatus(stringResource(it)) }
}

@Composable
internal fun addressStatus(model: SignInModel): SignInStatus? {
    val problem = model.errorMessage
    return when {
        model.activity is Activity.Provider ->
            SignInStatus(stringResource(R.string.sign_in_browser_hint))
        problem != null -> SignInStatus(problem, problem = true)
        model.offline ->
            SignInStatus(
                stringResource(
                    if (model.offlineTries == 0) R.string.sign_in_offline
                    else R.string.sign_in_still_offline
                ),
                problem = true,
                tries = model.offlineTries,
            )
        model.providerCancelled -> SignInStatus(stringResource(R.string.sign_in_cancelled))
        model.codeNotice == SignInModel.CodeNotice.Resent ->
            SignInStatus(stringResource(R.string.sign_in_resent))
        else -> null
    }
}

/** The one place sign-in speaks. [lines] are kept free for it, so nothing below it moves. */
@Composable
internal fun SignInStatusLine(
    status: SignInStatus?,
    modifier: Modifier = Modifier,
    lines: Int = 2,
) {
    val haptics = rememberCapHaptics()
    val shake = remember { Animatable(0f) }
    LaunchedEffect(status) {
        if (status?.problem != true) return@LaunchedEffect
        haptics.reject()
        if (status.tries > 0) shake.shake()
    }
    val kept = with(LocalDensity.current) { (CapType.bodyText.lineHeight * lines).toDp() }
    AnimatedContent(
        targetState = status,
        modifier = modifier.fillMaxWidth().heightIn(min = kept).shaken(shake),
        transitionSpec = {
            fadeIn(tween(LINE_FADE_MILLIS)) togetherWith fadeOut(tween(LINE_FADE_MILLIS / 2))
        },
        contentKey = { it?.text },
        label = "sign-in status",
    ) { shown ->
        if (shown == null) return@AnimatedContent
        val label = stringResource(R.string.error_text_label, shown.text)
        Text(
            shown.text,
            Modifier.fillMaxWidth()
                .then(
                    if (shown.problem)
                        Modifier.clearAndSetSemantics {
                            contentDescription = label
                            liveRegion = LiveRegionMode.Polite
                        }
                    else Modifier.semantics { liveRegion = LiveRegionMode.Polite }
                ),
            color =
                if (shown.problem) CapTheme.colors.warning else CapTheme.colors.onCanvasSecondary,
            style = CapType.bodyText,
        )
    }
}

/** A head shaken no, for an answer that didn't work. */
internal suspend fun Animatable<Float, AnimationVector1D>.shake() {
    animateTo(0f, spring(dampingRatio = 0.18f, stiffness = 1400f), SHAKE_SPEED)
}

internal fun Modifier.shaken(by: Animatable<Float, AnimationVector1D>) = offset {
    IntOffset((by.value * density).roundToInt(), 0)
}

private const val LINE_FADE_MILLIS = 120
private const val SHAKE_SPEED = 900f
