package so.cap.mobile

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.EaseInOut
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import so.cap.mobile.app.AppModel
import so.cap.mobile.app.Phase
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.LocalImageLoader
import so.cap.mobile.features.auth.SignInScreen

class MainActivity : ComponentActivity() {
    private val services
        get() = (application as CapApplication).services

    private val model: AppModel by viewModels {
        viewModelFactory {
            initializer {
                val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
                AppModel(services.vault, services.api, scope)
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            CompositionLocalProvider(
                LocalImageLoader provides services.images,
                LocalCapEnvironment provides services.environment,
            ) {
                CapTheme { Root(model) }
            }
        }
    }
}

private const val PHASE_FADE_MILLIS = 300

@Composable
private fun Root(model: AppModel) {
    val phase by model.phase.collectAsState()
    AnimatedContent(
        targetState = phase,
        transitionSpec = {
            fadeIn(tween(PHASE_FADE_MILLIS, easing = EaseInOut)) togetherWith
                fadeOut(tween(PHASE_FADE_MILLIS, easing = EaseInOut))
        },
        contentKey = { (it as? Phase.SignedIn)?.credentials?.apiKey },
    ) { current ->
        when (current) {
            is Phase.SignedOut -> SignInScreen(current.signIn)
            is Phase.SignedIn -> MainShell()
        }
    }
}
