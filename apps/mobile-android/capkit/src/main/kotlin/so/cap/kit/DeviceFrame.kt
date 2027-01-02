package so.cap.kit

import kotlin.math.max
import kotlin.math.min
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
enum class DeviceFinish {
    @SerialName("light") LIGHT,
    @SerialName("dark") DARK,
}

@Serializable
data class DeviceStyle(
    val frame: Boolean = false,
    val finish: DeviceFinish = DeviceFinish.DARK,
    val punchHole: Boolean = true,
    val cleanStatusBar: Boolean = false,
    val line: Boolean = false,
)

@Serializable data class InsetRect(val left: Int, val top: Int, val right: Int, val bottom: Int)

@Serializable
data class ScreenInsets(
    val width: Int,
    val height: Int,
    val statusBar: Int,
    val cutouts: List<InsetRect> = emptyList(),
    val statusBarMayBeAbsent: Boolean = false,
) {
    /** Of only the columns from [left] until [right]. */
    fun between(left: Int, right: Int): ScreenInsets =
        copy(
            width = right - left,
            cutouts =
                cutouts
                    .filter { it.left < right && it.right > left }
                    .map {
                        it.copy(
                            left = maxOf(it.left, left) - left,
                            right = minOf(it.right, right) - left,
                        )
                    },
        )
}

@Serializable
data class InsetSpan(val start: Double, val insets: ScreenInsets, val barColor: Rgb? = null)

data class StudioCircle(val x: Double, val y: Double, val radius: Double)

data class DeviceGeometry(
    val body: StudioRect,
    val bodyRadius: Double,
    val screen: StudioRect,
    val screenRadius: Double,
)

data class StatusBarGeometry(val bar: StudioRect, val cutouts: List<StudioRect>) {
    fun placed(scale: Double, x: Double, y: Double): StatusBarGeometry =
        StatusBarGeometry(bar.placed(scale, x, y), cutouts.map { it.placed(scale, x, y) })
}

fun StudioRect.placed(scale: Double, x: Double, y: Double): StudioRect =
    StudioRect(x + this.x * scale, y + this.y * scale, width * scale, height * scale)

data class StatusBarLayout(
    val bar: StudioRect,
    val time: StudioRect?,
    val signal: StudioRect?,
    val battery: StudioRect?,
)

object DeviceFrames {
    const val BEZEL = 0.04
    const val PUNCH_HOLE = 0.018
    const val PUNCH_HOLE_INSET = 2.2
    private const val ROUNDISH = 1.6

    fun bezel(width: Double, height: Double): Double = min(width, height) * BEZEL

    fun framed(track: StudioTrack): StudioSize {
        val bezel = bezel(track.width.toDouble(), track.height.toDouble())
        return StudioSize(track.width + 2 * bezel, track.height + 2 * bezel)
    }

    fun geometry(screen: StudioRect, screenRadius: Double): DeviceGeometry {
        val bezel = bezel(screen.width, screen.height)
        return DeviceGeometry(
            StudioRect(
                screen.x - bezel,
                screen.y - bezel,
                screen.width + 2 * bezel,
                screen.height + 2 * bezel,
            ),
            screenRadius + bezel,
            screen,
            screenRadius,
        )
    }

    fun punchHole(screen: StudioRect, statusBar: StatusBarGeometry?): StudioCircle {
        val cutout =
            statusBar?.cutouts?.singleOrNull()?.takeIf {
                max(it.width, it.height) <= ROUNDISH * min(it.width, it.height)
            }
        if (cutout != null) {
            return StudioCircle(
                cutout.x + cutout.width / 2,
                cutout.y + cutout.height / 2,
                max(cutout.width, cutout.height) / 2,
            )
        }
        val radius = min(screen.width, screen.height) * PUNCH_HOLE
        if (screen.width > screen.height) {
            return StudioCircle(
                screen.x + radius * PUNCH_HOLE_INSET,
                screen.y + screen.height / 2,
                radius,
            )
        }
        val inset =
            statusBar?.let { it.bar.y - screen.y + it.bar.height / 2 }
                ?: (radius * PUNCH_HOLE_INSET)
        return StudioCircle(screen.x + screen.width / 2, screen.y + inset, radius)
    }
}

object StatusBars {
    const val TIME = "9:41"
    const val PADDING = 0.6
    const val EDGE_PADDING = 0.045
    const val CUTOUT_GAP = 0.3
    const val TEXT = 0.5
    const val TIME_WIDTH = 1.3
    const val ICON = 0.5
    const val BATTERY_WIDTH = 0.3
    const val ICON_GAP = 0.25

    fun geometry(insets: ScreenInsets, track: StudioTrack): StatusBarGeometry? {
        if (insets.statusBar <= 0 || insets.width <= 0 || insets.height <= 0) return null
        val scale =
            min(track.width.toDouble() / insets.width, track.height.toDouble() / insets.height)
        val left = (track.width - insets.width * scale) / 2
        val top = (track.height - insets.height * scale) / 2
        val bar = StudioRect(left, top, insets.width * scale, insets.statusBar * scale)
        val cutouts =
            insets.cutouts
                .map {
                    StudioRect(
                        left + it.left * scale,
                        top + it.top * scale,
                        (it.right - it.left) * scale,
                        (it.bottom - it.top) * scale,
                    )
                }
                .filter {
                    it.width > 0 && it.height > 0 && it.y < bar.bottom && it.bottom > bar.y
                }
        return StatusBarGeometry(bar, cutouts)
    }

    fun layout(geometry: StatusBarGeometry): StatusBarLayout {
        val bar = geometry.bar
        val unit = bar.height
        val padding = max(PADDING * unit, EDGE_PADDING * bar.width)
        var free = listOf(bar.x + padding to bar.right - padding)
        for (cutout in geometry.cutouts) {
            val from = cutout.x - CUTOUT_GAP * unit
            val to = cutout.right + CUTOUT_GAP * unit
            free = free.flatMap { (start, end) ->
                listOf(start to min(end, from), max(start, to) to end).filter {
                    it.second > it.first
                }
            }
        }
        val timeWidth = TIME_WIDTH * unit
        val iconsWidth = (ICON + ICON_GAP + BATTERY_WIDTH) * unit
        val time =
            free
                .firstOrNull { it.second - it.first >= timeWidth }
                ?.let {
                    StudioRect(it.first, bar.y + (1 - TEXT) / 2 * unit, timeWidth, TEXT * unit)
                }
        val end =
            free
                .lastOrNull {
                    it.second - it.first >= iconsWidth &&
                        (time == null || it.second - iconsWidth >= time.right + ICON_GAP * unit)
                }
                ?.second
        val iconTop = bar.y + (1 - ICON) / 2 * unit
        val battery = end?.let {
            StudioRect(it - BATTERY_WIDTH * unit, iconTop, BATTERY_WIDTH * unit, ICON * unit)
        }
        val signal = battery?.let {
            StudioRect(it.x - (ICON_GAP + ICON) * unit, iconTop, ICON * unit, ICON * unit)
        }
        return StatusBarLayout(bar, time, signal, battery)
    }

    fun backgroundColor(pixels: IntArray): Rgb {
        fun median(shift: Int): Int {
            val channel = pixels.map { (it shr shift) and 0xFF }.sorted()
            return channel.getOrElse(channel.size / 2) { 0 }
        }
        return Rgb(median(16), median(8), median(0))
    }

    fun darkContent(color: Rgb): Boolean =
        0.2126 * color.red + 0.7152 * color.green + 0.0722 * color.blue > 140
}
