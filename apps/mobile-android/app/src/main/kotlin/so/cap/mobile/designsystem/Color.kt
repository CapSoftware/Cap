package so.cap.mobile.designsystem

import androidx.compose.material3.ColorScheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color

object CapColorTokens {
    val Midnight = Color(0xFF0A0C10)
    val Frost = Color(0xFFF3F6FB)
    val QuietFillLight = Color(0xFFE6ECF5)
    val QuietFillDark = Color(0xFF1F2632)
    val Blue = Color(0xFF4785FF)
    val BlueSoft = Color(0xFFADC9FF)
    val Green = Color(0xFF30A46C)
    val Yellow = Color(0xFFFFD60A)
    val Orange = Color(0xFFFF8A00)
    val Sky = Color(0xFF2EB4FF)
    val SkyTop = Color(0xFF0090FF)
    val SkyBottom = Color(0xFFC5EAFF)
    val White = Color(0xFFFFFFFF)
}

object CapWallpaperColors {
    val sky = listOf(CapColorTokens.SkyTop, CapColorTokens.Sky, CapColorTokens.SkyBottom)
    val skySwatch = listOf(CapColorTokens.SkyTop, CapColorTokens.SkyBottom)
    val duskSwatch = listOf(Color(0xFF2E3A6E), Color(0xFFF2A07B))
    val paper = Color(0xFFF0EEE8)
    val ink = Color(0xFF1B1B1B)
    val inkBorder = Color(0xFF3A3A3A)
    val mint = Color(0xFFBFE8D5)
    val sand = Color(0xFFE7D9C4)

    val skyBrush = Brush.verticalGradient(sky)
    val skySwatchBrush = Brush.verticalGradient(skySwatch)
    val duskSwatchBrush = Brush.verticalGradient(duskSwatch)
}

object CapAnnotationColors {
    val blue = CapColorTokens.Blue
    val sky = CapColorTokens.Sky
    val yellow = CapColorTokens.Yellow
    val orange = CapColorTokens.Orange
    val green = CapColorTokens.Green
    val white = CapColorTokens.White
    val black = Color(0xFF111111)
    val blackBorder = Color(0xFF606060)
    val all = listOf(blue, sky, yellow, orange, green, white, black)
}

@Immutable
data class CapColors(
    val isDark: Boolean,
    val canvas: Color,
    val onCanvas: Color,
    val onCanvasSecondary: Color,
    val panel: Color,
    val quietFill: Color,
    val hairline: Color,
    val link: Color,
    val focus: Color,
    val thumb: Color,
    val mutedControl: Color,
    val switchOffTrack: Color,
    val success: Color,
    val warning: Color,
) {
    val action = Color(0xFF326CE2)
    val onAction = CapColorTokens.White
    val blue = CapColorTokens.Blue
    val blueSoft = CapColorTokens.BlueSoft
    val caution = CapColorTokens.Yellow
    val playhead = Color(0xFFFF345C)
    val viewer = Color(0xFF081A3D)
    val viewerFocus = Color(0xFF9DC5FF)
    val tray = Color(0xFF0D2248)
    val selectedTray = Color(0xFF213B65)
    val scrim = Color(0xFF05070B).copy(alpha = if (isDark) 0.64f else 0.4f)
}

internal val LightCapColors =
    CapColors(
        isDark = false,
        canvas = CapColorTokens.White,
        onCanvas = CapColorTokens.Midnight,
        onCanvasSecondary = Color(0xFF5B6472),
        panel = CapColorTokens.Frost,
        quietFill = CapColorTokens.QuietFillLight,
        hairline = Color(0xFFE1E7F0),
        link = Color(0xFF2356BD),
        focus = CapColorTokens.Blue,
        thumb = CapColorTokens.White,
        mutedControl = Color(0xFFB3BCCB),
        switchOffTrack = Color(0xFF848D9C),
        success = Color(0xFF1F7A4D),
        warning = Color(0xFF9A5200),
    )

internal val DarkCapColors =
    CapColors(
        isDark = true,
        canvas = CapColorTokens.Midnight,
        onCanvas = CapColorTokens.Frost,
        onCanvasSecondary = Color(0xFFAFBBD0),
        panel = Color(0xFF141922),
        quietFill = CapColorTokens.QuietFillDark,
        hairline = Color(0xFF232A36),
        link = CapColorTokens.BlueSoft,
        focus = CapColorTokens.BlueSoft,
        thumb = Color(0xFF2C3546),
        mutedControl = Color(0xFF55607A),
        switchOffTrack = Color(0xFF667085),
        success = Color(0xFF5CCB95),
        warning = Color(0xFFFFB05C),
    )

// At night height reads as light, so a surface floating over the canvas moves one step up and
// everything resting on it moves with it. By day the scrim and shadow already say it.
internal fun CapColors.raised(): CapColors =
    if (!isDark) this
    else
        copy(
            canvas = Color(0xFF141922),
            panel = Color(0xFF1E2532),
            quietFill = Color(0xFF283142),
            hairline = Color(0xFF2A3342),
            thumb = Color(0xFF364156),
        )

internal val MediaCapColors =
    DarkCapColors.copy(
        canvas = DarkCapColors.viewer,
        onCanvas = CapColorTokens.White,
        onCanvasSecondary = Color(0xFFB4C4E0),
        panel = DarkCapColors.tray,
        quietFill = Color(0xFF17305A),
        hairline = Color(0xFF1C3560),
        link = DarkCapColors.viewerFocus,
        focus = DarkCapColors.viewerFocus,
        thumb = DarkCapColors.selectedTray,
        mutedControl = Color(0xFF55709E),
        switchOffTrack = Color(0xFF5F779F),
    )

internal val LocalCapColors = staticCompositionLocalOf { LightCapColors }

internal val LightColorScheme: ColorScheme = LightCapColors.materialScheme()

internal val DarkColorScheme: ColorScheme = DarkCapColors.materialScheme()

internal fun CapColors.materialScheme(): ColorScheme {
    val base = if (isDark) darkColorScheme() else lightColorScheme()
    val inverse = if (isDark) LightCapColors else DarkCapColors
    val onLink = if (isDark) CapColorTokens.Midnight else CapColorTokens.White
    return base.copy(
        primary = link,
        onPrimary = onLink,
        primaryContainer = CapColorTokens.BlueSoft,
        onPrimaryContainer = CapColorTokens.Midnight,
        inversePrimary = inverse.link,
        secondary = link,
        onSecondary = onLink,
        secondaryContainer = panel,
        onSecondaryContainer = onCanvas,
        tertiary = link,
        onTertiary = onLink,
        tertiaryContainer = CapColorTokens.BlueSoft,
        onTertiaryContainer = CapColorTokens.Midnight,
        background = canvas,
        onBackground = onCanvas,
        surface = canvas,
        onSurface = onCanvas,
        surfaceVariant = panel,
        onSurfaceVariant = onCanvasSecondary,
        surfaceTint = if (isDark) link else action,
        inverseSurface = inverse.canvas,
        inverseOnSurface = inverse.onCanvas,
        error = warning,
        onError = onLink,
        errorContainer = panel,
        onErrorContainer = warning,
        outline = mutedControl,
        outlineVariant = hairline,
        scrim = scrim,
        surfaceBright = if (isDark) panel else canvas,
        surfaceDim = if (isDark) canvas else panel,
        surfaceContainerLowest = canvas,
        surfaceContainerLow = if (isDark) panel else canvas,
        surfaceContainer = panel,
        surfaceContainerHigh = panel,
        surfaceContainerHighest = quietFill,
    )
}
