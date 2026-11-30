package so.cap.mobile.designsystem

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.ReadOnlyComposable

object CapTheme {
    val colors: CapColors
        @Composable @ReadOnlyComposable get() = LocalCapColors.current
}

@Composable
fun CapTheme(darkTheme: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    CompositionLocalProvider(
        LocalCapColors provides if (darkTheme) DarkCapColors else LightCapColors
    ) {
        MaterialTheme(
            colorScheme = if (darkTheme) DarkColorScheme else LightColorScheme,
            typography = CapMaterialTypography,
            content = content,
        )
    }
}
