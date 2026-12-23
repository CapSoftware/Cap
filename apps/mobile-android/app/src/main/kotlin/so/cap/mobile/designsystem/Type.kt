package so.cap.mobile.designsystem

import androidx.compose.material3.Typography
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.BaselineShift
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import so.cap.mobile.R

object CapType {
    private val instrumentSans = FontFamily(Font(R.font.instrument_sans_medium, FontWeight.Medium))
    private val instrumentSerif = FontFamily(Font(R.font.instrument_serif_regular))
    private val geist =
        FontFamily(
            Font(R.font.geist_regular, FontWeight.Normal),
            Font(R.font.geist_medium, FontWeight.Medium),
        )

    val libraryTitle = heading(46, 54, -0.042f)
    val opening = heading(36, 40, -0.036f)
    val section = heading(32, 36, -0.032f)
    val panelHeading = heading(26, 32, -0.026f)
    val heading = heading(22, 28, -0.02f)

    val idleClock = time(116, 122, 0f)
    val metric = time(40, 44, 0f)
    val mediaTime = time(32, 38, 0.004f)
    val clock = time(20, 26, 0.008f)

    val reading = text(17, 25, FontWeight.Normal, -0.012f)
    val rowTitle = text(17, 23, FontWeight.Medium, -0.014f)
    val bodyText = text(16, 23, FontWeight.Normal, -0.01f)
    val control = text(16, 22, FontWeight.Medium, -0.012f)
    val secondary = text(14, 20, FontWeight.Normal, -0.004f)
    val caption = text(13, 18, FontWeight.Normal, 0f)
    val label = text(12, 16, FontWeight.Medium, 0.004f)
    val timeLink = control.monospacedDigit().copy(textDecoration = TextDecoration.Underline)

    val quote = style(instrumentSerif, 32, 36, FontWeight.Normal, -0.02f)

    private fun heading(size: Int, lineHeight: Int, tracking: Float) =
        style(instrumentSans, size, lineHeight, FontWeight.Medium, tracking)

    private fun time(size: Int, lineHeight: Int, tracking: Float) =
        heading(size, lineHeight, tracking).monospacedDigit()

    private fun text(size: Int, lineHeight: Int, weight: FontWeight, tracking: Float) =
        style(geist, size, lineHeight, weight, tracking)

    private fun style(
        family: FontFamily,
        size: Int,
        lineHeight: Int,
        weight: FontWeight,
        tracking: Float,
    ) =
        TextStyle(
            fontFamily = family,
            fontSize = size.sp,
            lineHeight = lineHeight.sp,
            fontWeight = weight,
            letterSpacing = tracking.em,
            lineHeightStyle =
                LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.None),
        )
}

fun TextStyle.monospacedDigit(): TextStyle = copy(fontFeatureSettings = "tnum")

// The colon in Instrument Sans sits on the baseline and carries the spacing of a letter. Between
// lining digits it reads low and loose, so it is raised to their centre and drawn in.
fun capTime(text: String): AnnotatedString = buildAnnotatedString {
    text.forEachIndexed { index, char ->
        when {
            char == ':' -> withStyle(ColonStyle) { append(char) }
            text.getOrNull(index + 1) == ':' -> withStyle(BeforeColonStyle) { append(char) }
            else -> append(char)
        }
    }
}

private val ColonStyle = SpanStyle(letterSpacing = (-0.03).em, baselineShift = BaselineShift(0.12f))
private val BeforeColonStyle = SpanStyle(letterSpacing = (-0.03).em)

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
        labelSmall = CapType.label,
    )
}
