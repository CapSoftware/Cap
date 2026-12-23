package so.cap.mobile.features.auth

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.auth.SignInModel.Step

@Composable
fun SignInScreen(model: SignInModel, notice: String?, onProvider: (String) -> Unit) {
    val context = LocalContext.current
    LaunchedEffect(model) { model.loadConfig() }
    LaunchedEffect(model, context) { context.online().collect(model::noteOnline) }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { model.noteResumed() }
    Surface(modifier = Modifier.fillMaxSize(), color = CapTheme.colors.canvas) {
        AnimatedContent(
            targetState = model.step == Step.Start,
            transitionSpec = {
                val towards = if (targetState) -1 else 1
                fadeIn(CapMotion.fade()) +
                    slideInHorizontally(CapMotion.smooth()) { it / 10 * towards } togetherWith
                    fadeOut(CapMotion.fade()) +
                        slideOutHorizontally(CapMotion.smooth()) { -it / 10 * towards }
            },
            label = "sign-in step",
        ) { start ->
            if (start) StartScreen(model, notice, onProvider) else AddressScreen(model, onProvider)
        }
    }
}
