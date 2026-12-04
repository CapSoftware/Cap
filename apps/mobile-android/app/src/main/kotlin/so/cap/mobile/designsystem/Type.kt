package so.cap.mobile.designsystem

import androidx.compose.material3.Typography
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import so.cap.mobile.R

val CapFontFamily =
    FontFamily(
        Font(R.font.inter_regular, FontWeight.Normal),
        Font(R.font.inter_medium, FontWeight.Medium),
        Font(R.font.inter_semibold, FontWeight.SemiBold),
    )

object CapType {
    val hugeNumeric = capTextStyle(152, 152, FontWeight.SemiBold, (-0.045f).em, numeric = true)
    val libraryCount = capTextStyle(96, 96, FontWeight.SemiBold, (-0.045f).em, numeric = true)
    val bigOption = capTextStyle(48, 56, FontWeight.SemiBold, (-0.04f).em, numeric = true)
    val pickerNumber = capTextStyle(44, 48, FontWeight.SemiBold, (-0.04f).em, numeric = true)
    val largeMetric = capTextStyle(40, 44, FontWeight.SemiBold, numeric = true)
    val notificationNumeric = capTextStyle(32, 36, FontWeight.SemiBold, (-0.03f).em, numeric = true)
    val screenTitle = capTextStyle(28, 34, FontWeight.SemiBold, (-0.02f).em)
    val sliderValue = capTextStyle(28, 32, FontWeight.SemiBold, (-0.03f).em, numeric = true)
    val detailTitle = capTextStyle(22, 28, FontWeight.SemiBold, (-0.015f).em)
    val panelTitle = capTextStyle(17, 24, FontWeight.SemiBold)
    val rowTitle = capTextStyle(16, 22, FontWeight.SemiBold)
    val body = capTextStyle(15, 22, FontWeight.Normal)
    val bodyStrong = capTextStyle(15, 22, FontWeight.SemiBold)
    val metadata = capTextStyle(14, 20, FontWeight.Normal)
    val metadataStrong = capTextStyle(14, 20, FontWeight.SemiBold)
    val small = capTextStyle(13, 18, FontWeight.Normal)
    val smallStrong = capTextStyle(13, 18, FontWeight.SemiBold)
    val tinyLabel = capTextStyle(12, 16, FontWeight.SemiBold)

    val largeTitle = screenTitle
    val title = screenTitle
    val title2 = detailTitle
    val title3 = panelTitle
    val headline = rowTitle
    val subheadline = body
    val footnote = small
    val caption = tinyLabel
    val caption2 = tinyLabel
}

private fun capTextStyle(
    size: Int,
    lineHeight: Int,
    weight: FontWeight,
    tracking: TextUnit = TextUnit.Unspecified,
    numeric: Boolean = false,
) =
    TextStyle(
        fontFamily = CapFontFamily,
        fontSize = size.sp,
        lineHeight = lineHeight.sp,
        fontWeight = weight,
        letterSpacing = tracking,
        fontFeatureSettings = if (numeric) "tnum" else null,
    )

fun TextStyle.monospacedDigit(): TextStyle = copy(fontFeatureSettings = "tnum")

internal val CapMaterialTypography =
    Typography(
        displayLarge = CapType.hugeNumeric,
        displayMedium = CapType.libraryCount,
        displaySmall = CapType.bigOption,
        headlineLarge = CapType.largeMetric,
        headlineMedium = CapType.screenTitle,
        headlineSmall = CapType.detailTitle,
        titleLarge = CapType.detailTitle,
        titleMedium = CapType.panelTitle,
        titleSmall = CapType.rowTitle,
        bodyLarge = CapType.body,
        bodyMedium = CapType.metadata,
        bodySmall = CapType.small,
        labelLarge = CapType.bodyStrong,
        labelMedium = CapType.metadataStrong,
        labelSmall = CapType.tinyLabel,
    )
