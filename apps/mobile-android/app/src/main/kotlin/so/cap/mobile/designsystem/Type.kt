package so.cap.mobile.designsystem

import androidx.compose.material3.Typography
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

object CapType {
    val largeTitle = TextStyle(fontSize = 34.sp, lineHeight = 41.sp)
    val title = TextStyle(fontSize = 28.sp, lineHeight = 34.sp)
    val title2 = TextStyle(fontSize = 22.sp, lineHeight = 28.sp)
    val title3 = TextStyle(fontSize = 20.sp, lineHeight = 25.sp)
    val headline = TextStyle(fontSize = 17.sp, lineHeight = 22.sp, fontWeight = FontWeight.SemiBold)
    val body = TextStyle(fontSize = 17.sp, lineHeight = 22.sp)
    val subheadline = TextStyle(fontSize = 15.sp, lineHeight = 20.sp)
    val footnote = TextStyle(fontSize = 13.sp, lineHeight = 18.sp)
    val caption = TextStyle(fontSize = 12.sp, lineHeight = 16.sp)
    val caption2 = TextStyle(fontSize = 11.sp, lineHeight = 13.sp)
}

fun TextStyle.monospacedDigit(): TextStyle = copy(fontFeatureSettings = "tnum")

internal val CapMaterialTypography =
    Typography(
        displayLarge = CapType.largeTitle.copy(fontWeight = FontWeight.Bold),
        displayMedium = CapType.largeTitle.copy(fontWeight = FontWeight.Bold),
        displaySmall = CapType.largeTitle.copy(fontWeight = FontWeight.Bold),
        headlineLarge = CapType.largeTitle.copy(fontWeight = FontWeight.Bold),
        headlineMedium = CapType.title.copy(fontWeight = FontWeight.Bold),
        headlineSmall = CapType.title2.copy(fontWeight = FontWeight.SemiBold),
        titleLarge = CapType.title3.copy(fontWeight = FontWeight.SemiBold),
        titleMedium = CapType.headline,
        titleSmall = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold),
        bodyLarge = CapType.body,
        bodyMedium = CapType.subheadline,
        bodySmall = CapType.footnote,
        labelLarge = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold),
        labelMedium = CapType.caption.copy(fontWeight = FontWeight.Medium),
        labelSmall = CapType.caption2.copy(fontWeight = FontWeight.Medium),
    )
