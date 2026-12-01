package so.cap.mobile.designsystem

import androidx.compose.material3.ColorScheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color

@Immutable
data class CapColors(
    val blue: Color,
    val blueSoft: Color,
    val success: Color,
    val warning: Color,
    val caution: Color,
    val purple: Color,
)

internal val LightCapColors =
    CapColors(
        blue = Color(0xFF4785FF),
        blueSoft = Color(0xFFADC9FF),
        success = Color(0xFF34C759),
        warning = Color(0xFFFF9500),
        caution = Color(0xFFFFCC00),
        purple = Color(0xFFAF52DE),
    )

internal val DarkCapColors =
    CapColors(
        blue = Color(0xFF5C93FF),
        blueSoft = Color(0xFF2B4A85),
        success = Color(0xFF30D158),
        warning = Color(0xFFFF9F0A),
        caution = Color(0xFFFFD60A),
        purple = Color(0xFFBF5AF2),
    )

internal val LocalCapColors = staticCompositionLocalOf { LightCapColors }

internal val LightColorScheme: ColorScheme =
    lightColorScheme(
        primary = Color(0xFF276BF0),
        onPrimary = Color(0xFFFFFFFF),
        primaryContainer = Color(0xFFADC9FF),
        onPrimaryContainer = Color(0xFF1E3A8A),
        inversePrimary = Color(0xFF5C93FF),
        secondary = Color(0xFF276BF0),
        onSecondary = Color(0xFFFFFFFF),
        secondaryContainer = Color(0xFFE9E9EE),
        onSecondaryContainer = Color(0xFF000000),
        tertiary = Color(0xFF4785FF),
        onTertiary = Color(0xFFFFFFFF),
        tertiaryContainer = Color(0xFFADC9FF),
        onTertiaryContainer = Color(0xFF1E3A8A),
        background = Color(0xFFFFFFFF),
        onBackground = Color(0xFF000000),
        surface = Color(0xFFFFFFFF),
        onSurface = Color(0xFF000000),
        surfaceVariant = Color(0xFFF2F2F7),
        onSurfaceVariant = Color(0xFF6C6C70),
        surfaceTint = Color(0xFF276BF0),
        inverseSurface = Color(0xFF1C1C1E),
        inverseOnSurface = Color(0xFFFFFFFF),
        error = Color(0xFFD70015),
        onError = Color(0xFFFFFFFF),
        errorContainer = Color(0xFFFFDAD6),
        onErrorContainer = Color(0xFF410002),
        outline = Color(0xFF8E8E93),
        outlineVariant = Color(0xFFC6C6C8),
        scrim = Color(0xFF000000),
        surfaceBright = Color(0xFFFFFFFF),
        surfaceDim = Color(0xFFE5E5EA),
        surfaceContainerLowest = Color(0xFFFFFFFF),
        surfaceContainerLow = Color(0xFFF7F7FA),
        surfaceContainer = Color(0xFFF2F2F7),
        surfaceContainerHigh = Color(0xFFECECF0),
        surfaceContainerHighest = Color(0xFFE5E5EA),
    )

internal val DarkColorScheme: ColorScheme =
    darkColorScheme(
        primary = Color(0xFF5C93FF),
        onPrimary = Color(0xFF001A41),
        primaryContainer = Color(0xFF2B4A85),
        onPrimaryContainer = Color(0xFFDCE7FF),
        inversePrimary = Color(0xFF276BF0),
        secondary = Color(0xFF5C93FF),
        onSecondary = Color(0xFF001A41),
        secondaryContainer = Color(0xFF2C2C2E),
        onSecondaryContainer = Color(0xFFFFFFFF),
        tertiary = Color(0xFF5C93FF),
        onTertiary = Color(0xFF001A41),
        tertiaryContainer = Color(0xFF2B4A85),
        onTertiaryContainer = Color(0xFFDCE7FF),
        background = Color(0xFF000000),
        onBackground = Color(0xFFFFFFFF),
        surface = Color(0xFF000000),
        onSurface = Color(0xFFFFFFFF),
        surfaceVariant = Color(0xFF1C1C1E),
        onSurfaceVariant = Color(0xFF98989F),
        surfaceTint = Color(0xFF5C93FF),
        inverseSurface = Color(0xFFF2F2F7),
        inverseOnSurface = Color(0xFF000000),
        error = Color(0xFFFF453A),
        onError = Color(0xFF410002),
        errorContainer = Color(0xFF93000A),
        onErrorContainer = Color(0xFFFFDAD6),
        outline = Color(0xFF636366),
        outlineVariant = Color(0xFF38383A),
        scrim = Color(0xFF000000),
        surfaceBright = Color(0xFF3A3A3C),
        surfaceDim = Color(0xFF000000),
        surfaceContainerLowest = Color(0xFF000000),
        surfaceContainerLow = Color(0xFF121214),
        surfaceContainer = Color(0xFF1C1C1E),
        surfaceContainerHigh = Color(0xFF2C2C2E),
        surfaceContainerHighest = Color(0xFF3A3A3C),
    )
