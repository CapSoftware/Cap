package so.cap.mobile.services

internal enum class WidgetLayout {
    Button,
    Column,
    Row,
    Recents,
}

internal data class WidgetShape(
    val layout: WidgetLayout,
    val starts: Int = 1,
    val details: Boolean = false,
    val caps: Int = 0,
)

internal fun widgetShape(widthDp: Float, heightDp: Float): WidgetShape {
    val starts = if (widthDp >= THREE_ACROSS) 3 else 2
    return when {
        widthDp < COLUMN_WIDTH -> WidgetShape(WidgetLayout.Button)
        widthDp < ROW_WIDTH ->
            if (heightDp >= COLUMN_HEIGHT) WidgetShape(WidgetLayout.Column, starts = 3)
            else WidgetShape(WidgetLayout.Button)
        heightDp >= RECENTS_TOP + CAP_ROW ->
            WidgetShape(
                WidgetLayout.Recents,
                starts,
                details = true,
                caps = ((heightDp - RECENTS_TOP) / CAP_ROW).toInt().coerceAtMost(MOST_CAPS),
            )
        else -> WidgetShape(WidgetLayout.Row, starts, details = heightDp >= DETAIL_HEIGHT)
    }
}

internal const val MOST_CAPS = 5
private const val COLUMN_WIDTH = 110f
private const val COLUMN_HEIGHT = 150f
private const val ROW_WIDTH = 210f
private const val THREE_ACROSS = 300f
private const val DETAIL_HEIGHT = 68f
private const val RECENTS_TOP = 88f
private const val CAP_ROW = 50f
