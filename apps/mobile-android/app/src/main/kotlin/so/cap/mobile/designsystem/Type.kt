package so.cap.mobile.designsystem

import androidx.compose.material3.Typography
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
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
    private val instrumentSans = FontFamily(Font(R.font.instrument_sans_medium, FontWeight.Medium))
    private val instrumentSerif = FontFamily(Font(R.font.instrument_serif_regular))
    private val geist =
        FontFamily(
            Font(R.font.geist_regular, FontWeight.Normal),
            Font(R.font.geist_medium, FontWeight.Medium),
        )

    val opening = capTextStyle(36, 40, FontWeight.Medium, (-0.049f).em, family = instrumentSans)
    val section = capTextStyle(32, 36, FontWeight.Medium, (-0.043f).em, family = instrumentSans)
    val libraryTitle =
        capTextStyle(46, 54, FontWeight.Medium, (-0.049f).em, family = instrumentSans)
    val panelHeading =
        capTextStyle(26, 32, FontWeight.Medium, (-0.043f).em, family = instrumentSans)
    val mediaTime =
        capTextStyle(
            32,
            38,
            FontWeight.Medium,
            (-0.043f).em,
            numeric = true,
            family = instrumentSans,
        )
    val idleClock =
        capTextStyle(
            116,
            122,
            FontWeight.Medium,
            (-0.049f).em,
            numeric = true,
            family = instrumentSans,
        )
    val quote = capTextStyle(32, 36, FontWeight.Normal, (-0.04f).em, family = instrumentSerif)
    val reading = capTextStyle(17, 25, FontWeight.Normal, (-0.02f).em, family = geist)
    val bodyText = capTextStyle(16, 23, FontWeight.Normal, (-0.02f).em, family = geist)
    val secondary = capTextStyle(14, 20, FontWeight.Normal, (-0.02f).em, family = geist)
    val control = capTextStyle(16, 22, FontWeight.Medium, (-0.02f).em, family = geist)
    val timeLink = control.monospacedDigit().copy(textDecoration = TextDecoration.Underline)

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
    family: FontFamily = CapFontFamily,
) =
    TextStyle(
        fontFamily = family,
        fontSize = size.sp,
        lineHeight = lineHeight.sp,
        fontWeight = weight,
        letterSpacing = tracking,
        fontFeatureSettings = if (numeric) "tnum" else null,
    )

fun TextStyle.monospacedDigit(): TextStyle = copy(fontFeatureSettings = "tnum")

internal val CapMaterialTypography by lazy {
    Typography(
        displayLarge = CapType.idleClock,
        displayMedium = CapType.libraryTitle,
        displaySmall = CapType.opening,
        headlineLarge = CapType.opening,
        headlineMedium = CapType.section,
        headlineSmall = CapType.panelHeading,
        titleLarge = CapType.panelHeading,
        titleMedium = CapType.control,
        titleSmall = CapType.secondary.copy(fontWeight = FontWeight.Medium),
        bodyLarge = CapType.reading,
        bodyMedium = CapType.bodyText,
        bodySmall = CapType.secondary,
        labelLarge = CapType.control,
        labelMedium = CapType.secondary.copy(fontWeight = FontWeight.Medium),
        labelSmall = CapType.secondary.copy(fontSize = 12.sp, lineHeight = 16.sp),
    )
}
