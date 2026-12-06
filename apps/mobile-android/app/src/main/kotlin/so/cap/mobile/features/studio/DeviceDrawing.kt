package so.cap.mobile.features.studio

import android.content.Context
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.font.createFontFamilyResolver
import androidx.compose.ui.text.intl.LocaleList
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import so.cap.kit.DeviceFinish
import so.cap.kit.DeviceGeometry
import so.cap.kit.Rgb
import so.cap.kit.StatusBarLayout
import so.cap.kit.StatusBars
import so.cap.kit.StudioCircle
import so.cap.kit.StudioRect

fun StudioRect.toRect(): Rect =
    Rect(Offset(x.toFloat(), y.toFloat()), Size(width.toFloat(), height.toFloat()))

fun exportTextMeasurer(context: Context): TextMeasurer =
    TextMeasurer(
        createFontFamilyResolver(context),
        LocaleList(context.resources.configuration.locales.toLanguageTags()),
        Density(1f),
        LayoutDirection.Ltr,
    )

fun DrawScope.drawDeviceBody(device: DeviceGeometry, finish: DeviceFinish) {
    val body = device.body.toRect()
    val bezel = (device.screen.x - device.body.x).toFloat()
    val border = bezel * SCREEN_BORDER
    val ring =
        Path().apply {
            fillType = PathFillType.EvenOdd
            addRoundRect(RoundRect(body, CornerRadius(device.bodyRadius.toFloat())))
            addRoundRect(
                RoundRect(device.screen.toRect(), CornerRadius(device.screenRadius.toFloat()))
            )
        }
    drawPath(ring, if (finish == DeviceFinish.DARK) DarkBody else LightBody)
    val glass = device.screen.toRect().inflate(border)
    drawRoundRect(
        Color.Black,
        topLeft = glass.topLeft,
        size = glass.size,
        cornerRadius = CornerRadius(device.screenRadius.toFloat() + border),
        style = Stroke(border * 2),
    )
    val rim = bezel * RIM
    drawRoundRect(
        if (finish == DeviceFinish.DARK) DarkRim else LightRim,
        topLeft = Offset(body.left + rim / 2, body.top + rim / 2),
        size = Size(body.width - rim, body.height - rim),
        cornerRadius = CornerRadius(device.bodyRadius.toFloat() - rim / 2),
        style = Stroke(rim),
    )
}

fun DrawScope.drawPunchHole(hole: StudioCircle) {
    val centre = Offset(hole.x.toFloat(), hole.y.toFloat())
    val radius = hole.radius.toFloat()
    drawCircle(Color.Black, radius, centre)
    drawCircle(
        Lens,
        radius * 0.3f,
        Offset(centre.x - radius * 0.25f, centre.y - radius * 0.25f),
    )
}

fun DrawScope.drawStatusBar(layout: StatusBarLayout, color: Rgb?, text: TextMeasurer) {
    val background = color ?: BLACK
    drawRect(Color(background.argb), layout.bar.toRect().topLeft, layout.bar.toRect().size)
    val content = if (StatusBars.darkContent(background)) DarkContent else Color.White
    layout.time?.let { box ->
        val measured =
            text.measure(
                StatusBars.TIME,
                TextStyle(
                    color = content,
                    fontSize = box.height.toFloat().toSp(),
                    fontWeight = FontWeight.Medium,
                ),
            )
        drawText(
            measured,
            topLeft =
                Offset(
                    box.x.toFloat(),
                    (box.y + box.height / 2).toFloat() - measured.size.height / 2f,
                ),
        )
    }
    layout.signal?.let { box ->
        val rect = box.toRect()
        val signal =
            Path().apply {
                moveTo(rect.left, rect.bottom)
                lineTo(rect.right, rect.bottom)
                lineTo(rect.right, rect.top)
                close()
            }
        drawPath(signal, content)
    }
    layout.battery?.let { box ->
        val rect = box.toRect()
        val cap = rect.height * BATTERY_CAP
        drawRect(
            content,
            topLeft = Offset(rect.left + rect.width * 0.3f, rect.top),
            size = Size(rect.width * 0.4f, cap),
        )
        drawRoundRect(
            content,
            topLeft = Offset(rect.left, rect.top + cap),
            size = Size(rect.width, rect.height - cap),
            cornerRadius = CornerRadius(rect.width * 0.18f),
        )
    }
}

private val BLACK = Rgb(0, 0, 0)
private val DarkBody = Color(0xFF1C1C1E)
private val DarkRim = Color(0xFF48484A)
private val LightBody = Color(0xFFE6E6E9)
private val LightRim = Color(0xFFB8B8BE)
private val DarkContent = Color(0xFF1F1F1F)
private val Lens = Color(0x3366708A)
private const val SCREEN_BORDER = 0.22f
private const val RIM = 0.1f
private const val BATTERY_CAP = 0.12f
