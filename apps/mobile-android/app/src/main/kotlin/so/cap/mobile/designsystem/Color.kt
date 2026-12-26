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
    val BackgroundLight = Color(0xFFFCFCFC)
    val BackgroundDark = Color(0xFF111111)
    val TextLight = Color(0xFF202020)
    val TextDark = Color(0xFFEEEEEE)
    val SecondaryTextLight = Color(0xFF646464)
    val SecondaryTextDark = Color(0xFFB4B4B4)
    val HairlineLight = Color(0xFFE0E0E0)
    val HairlineDark = Color(0xFF2A2A2A)
    val QuietFillLight = Color(0xFFE8E8E8)
    val QuietFillDark = Color(0xFF2A2A2A)
    val DialFaceLight = Color(0xFFF0F0F0)
    val DialFaceDark = Color(0xFF191919)
    val DialRimLight = Color(0xFFD9D9D9)
    val DialRimDark = Color(0xFF3A3A3A)
    val DialKnurlLight = Color(0xFFBBBBBB)
    val DialKnurlDark = Color(0xFF606060)
    val DialRing2Dark = Color(0xFF222222)
    val SwitchOffLight = Color(0xFF8D8D8D)
    val InactiveDark = Color(0xFF6E6E6E)
    val Blue = Color(0xFF4785FF)
    val BlueTextLight = Color(0xFF2B6BE8)
    val BlueSoft = Color(0xFFADC9FF)
    val RecordRed = Color(0xFFF74A3A)
    val Green = Color(0xFF30A46C)
    val Yellow = Color(0xFFFFD60A)
    val Orange = Color(0xFFFF8A00)
    val Sky = Color(0xFF2EB4FF)
    val SkyTop = Color(0xFF0090FF)
    val SkyBottom = Color(0xFFC5EAFF)
    val Ink = Color(0xFF1B1B1B)
    val White = Color(0xFFFFFFFF)
}

object CapWallpaperColors {
    val sky = listOf(CapColorTokens.SkyTop, CapColorTokens.Sky, CapColorTokens.SkyBottom)
    val skySwatch = listOf(CapColorTokens.SkyTop, CapColorTokens.SkyBottom)
    val duskSwatch = listOf(Color(0xFF2E3A6E), Color(0xFFF2A07B))
    val paper = Color(0xFFF0EEE8)
    val ink = CapColorTokens.Ink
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
    val black = CapColorTokens.BackgroundDark
    val blackBorder = Color(0xFF606060)
    val all = listOf(blue, sky, yellow, orange, green, white, black)
}

@Immutable
data class CapColors(
    val canvas: Color,
    val onCanvas: Color,
    val onCanvasSecondary: Color,
    val panel: Color,
    val link: Color,
    val focus: Color,
    val background: Color,
    val text: Color,
    val textSecondary: Color,
    val hairline: Color,
    val quietFill: Color,
    val dialFace: Color,
    val dialRim: Color,
    val dialKnurl: Color,
    val dialRing1: Color,
    val dialRing2: Color,
    val mutedControl: Color,
    val fineLine: Color,
    val switchOffTrack: Color,
    val editorBackground: Color,
    val editorText: Color,
    val editorTextSecondary: Color,
    val editorHairline: Color,
    val blue: Color,
    val blueSoft: Color,
    val record: Color,
    val success: Color,
    val warning: Color,
    val caution: Color,
    val purple: Color,
) {
    val action = Color(0xFF326CE2)
    val onAction = CapColorTokens.White
    val playhead = Color(0xFFFF345C)
    val viewer = Color(0xFF081A3D)
    val viewerFocus = Color(0xFF9DC5FF)
    val tray = Color(0xFF0D2248)
    val selectedTray = Color(0xFF213B65)
}

internal val LightCapColors =
    CapColors(
        canvas = CapColorTokens.White,
        onCanvas = CapColorTokens.Midnight,
        onCanvasSecondary = Color(0xFF5B6472),
        panel = CapColorTokens.Frost,
        link = Color(0xFF2356BD),
        focus = CapColorTokens.Blue,
        background = CapColorTokens.BackgroundLight,
        text = CapColorTokens.TextLight,
        textSecondary = CapColorTokens.SecondaryTextLight,
        hairline = CapColorTokens.HairlineLight,
        quietFill = CapColorTokens.QuietFillLight,
        dialFace = CapColorTokens.DialFaceLight,
        dialRim = CapColorTokens.DialRimLight,
        dialKnurl = CapColorTokens.DialKnurlLight,
        dialRing1 = CapColorTokens.HairlineLight,
        dialRing2 = CapColorTokens.QuietFillLight,
        mutedControl = CapColorTokens.DialKnurlLight,
        fineLine = CapColorTokens.White.copy(alpha = 0.18f),
        switchOffTrack = CapColorTokens.SwitchOffLight,
        editorBackground = CapColorTokens.BackgroundDark,
        editorText = CapColorTokens.TextDark,
        editorTextSecondary = CapColorTokens.SecondaryTextDark,
        editorHairline = CapColorTokens.HairlineDark,
        blue = CapColorTokens.Blue,
        blueSoft = CapColorTokens.BlueSoft,
        record = CapColorTokens.RecordRed,
        success = CapColorTokens.Green,
        warning = CapColorTokens.Orange,
        caution = CapColorTokens.Yellow,
        purple = Color(0xFFAF52DE),
    )

internal val DarkCapColors =
    CapColors(
        canvas = CapColorTokens.Midnight,
        onCanvas = CapColorTokens.Frost,
        onCanvasSecondary = Color(0xFFAFBBD0),
        panel = Color(0xFF141922),
        link = CapColorTokens.BlueSoft,
        focus = CapColorTokens.BlueSoft,
        background = CapColorTokens.BackgroundDark,
        text = CapColorTokens.TextDark,
        textSecondary = CapColorTokens.SecondaryTextDark,
        hairline = CapColorTokens.HairlineDark,
        quietFill = CapColorTokens.QuietFillDark,
        dialFace = CapColorTokens.DialFaceDark,
        dialRim = CapColorTokens.DialRimDark,
        dialKnurl = CapColorTokens.DialKnurlDark,
        dialRing1 = CapColorTokens.HairlineDark,
        dialRing2 = CapColorTokens.DialRing2Dark,
        mutedControl = CapColorTokens.DialKnurlDark,
        fineLine = Color.Black.copy(alpha = 0.16f),
        switchOffTrack = CapColorTokens.InactiveDark,
        editorBackground = CapColorTokens.BackgroundDark,
        editorText = CapColorTokens.TextDark,
        editorTextSecondary = CapColorTokens.SecondaryTextDark,
        editorHairline = CapColorTokens.HairlineDark,
        blue = CapColorTokens.Blue,
        blueSoft = CapColorTokens.BlueSoft,
        record = CapColorTokens.RecordRed,
        success = CapColorTokens.Green,
        warning = CapColorTokens.Orange,
        caution = CapColorTokens.Yellow,
        purple = Color(0xFFBF5AF2),
    )

internal val LocalCapColors = staticCompositionLocalOf { LightCapColors }

internal val LightColorScheme: ColorScheme =
    lightColorScheme(
        primary = LightCapColors.link,
        onPrimary = CapColorTokens.White,
        primaryContainer = CapColorTokens.BlueSoft,
        onPrimaryContainer = CapColorTokens.TextLight,
        inversePrimary = DarkCapColors.link,
        secondary = LightCapColors.link,
        onSecondary = CapColorTokens.White,
        secondaryContainer = LightCapColors.panel,
        onSecondaryContainer = LightCapColors.onCanvas,
        tertiary = LightCapColors.link,
        onTertiary = CapColorTokens.White,
        tertiaryContainer = CapColorTokens.BlueSoft,
        onTertiaryContainer = CapColorTokens.TextLight,
        background = LightCapColors.canvas,
        onBackground = LightCapColors.onCanvas,
        surface = LightCapColors.canvas,
        onSurface = LightCapColors.onCanvas,
        surfaceVariant = LightCapColors.panel,
        onSurfaceVariant = LightCapColors.onCanvasSecondary,
        surfaceTint = LightCapColors.action,
        inverseSurface = DarkCapColors.canvas,
        inverseOnSurface = DarkCapColors.onCanvas,
        error = Color(0xFFD70015),
        onError = CapColorTokens.White,
        errorContainer = Color(0xFFFFDAD6),
        onErrorContainer = Color(0xFF410002),
        outline = CapColorTokens.DialKnurlLight,
        outlineVariant = CapColorTokens.HairlineLight,
        scrim = Color.Black,
        surfaceBright = LightCapColors.canvas,
        surfaceDim = LightCapColors.panel,
        surfaceContainerLowest = LightCapColors.canvas,
        surfaceContainerLow = LightCapColors.canvas,
        surfaceContainer = LightCapColors.panel,
        surfaceContainerHigh = LightCapColors.panel,
        surfaceContainerHighest = CapColorTokens.HairlineLight,
    )

internal val DarkColorScheme: ColorScheme =
    darkColorScheme(
        primary = DarkCapColors.link,
        onPrimary = DarkCapColors.canvas,
        primaryContainer = CapColorTokens.BlueSoft,
        onPrimaryContainer = CapColorTokens.TextLight,
        inversePrimary = LightCapColors.link,
        secondary = DarkCapColors.link,
        onSecondary = DarkCapColors.canvas,
        secondaryContainer = DarkCapColors.panel,
        onSecondaryContainer = DarkCapColors.onCanvas,
        tertiary = DarkCapColors.link,
        onTertiary = DarkCapColors.canvas,
        tertiaryContainer = CapColorTokens.BlueSoft,
        onTertiaryContainer = CapColorTokens.TextLight,
        background = DarkCapColors.canvas,
        onBackground = DarkCapColors.onCanvas,
        surface = DarkCapColors.canvas,
        onSurface = DarkCapColors.onCanvas,
        surfaceVariant = DarkCapColors.panel,
        onSurfaceVariant = DarkCapColors.onCanvasSecondary,
        surfaceTint = DarkCapColors.link,
        inverseSurface = LightCapColors.canvas,
        inverseOnSurface = LightCapColors.onCanvas,
        error = Color(0xFFFF6B60),
        onError = Color(0xFF410002),
        errorContainer = Color(0xFF93000A),
        onErrorContainer = Color(0xFFFFDAD6),
        outline = CapColorTokens.DialKnurlDark,
        outlineVariant = CapColorTokens.HairlineDark,
        scrim = Color.Black,
        surfaceBright = DarkCapColors.panel,
        surfaceDim = DarkCapColors.canvas,
        surfaceContainerLowest = DarkCapColors.canvas,
        surfaceContainerLow = DarkCapColors.panel,
        surfaceContainer = DarkCapColors.panel,
        surfaceContainerHigh = DarkCapColors.panel,
        surfaceContainerHighest = CapColorTokens.DialRimDark,
    )
