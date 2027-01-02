package so.cap.kit

import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sqrt

enum class LookKind {
    PLAIN,
    MATCH,
    PAPER,
    INK,
    SKY,
    PHONE,
}

data class ScreenshotLook(val kind: LookKind, val background: BackgroundConfiguration)

object ScreenshotLooks {
    private const val SPACE = 0.075
    private const val MOST_SPACE = 0.13
    private const val CORNER = 0.055
    private const val SHADOW = 46.0
    private const val MOST_SAMPLED = 2.4

    fun padding(width: Double, height: Double): Double {
        val space = min(sqrt(width * height) * SPACE, min(width, height) * MOST_SPACE)
        return (space / (max(width, height) * StudioLayout.MAX_PADDING) * 100).coerceIn(1.0, 100.0)
    }

    fun rounding(width: Double, height: Double): Double {
        val radius = min(sqrt(width * height) * 0.034, min(width, height) * CORNER)
        return (radius / (min(width, height) / 2) * 100).coerceIn(0.0, 100.0)
    }

    fun balanced(source: BackgroundSource, size: StudioTrack, device: DeviceStyle) =
        BackgroundConfiguration(
            source = source,
            padding = padding(size.width.toDouble(), size.height.toDouble()),
            rounding = rounding(size.width.toDouble(), size.height.toDouble()),
            shadow = SHADOW,
            device = device,
        )

    fun all(
        size: StudioTrack,
        palette: List<PictureColour>,
        device: DeviceStyle,
    ): List<ScreenshotLook> {
        val bare = device.copy(frame = false)
        val match = suggested(palette).first()
        fun look(kind: LookKind, source: BackgroundSource, style: DeviceStyle = bare) =
            ScreenshotLook(kind, balanced(source, size, style))
        return listOfNotNull(
            ScreenshotLook(LookKind.PLAIN, Screenshots.DEFAULT_BACKGROUND.copy(device = bare)),
            look(LookKind.MATCH, match),
            look(LookKind.PAPER, Studio.PAPER_WALLPAPER),
            look(LookKind.INK, Studio.INK_WALLPAPER),
            look(LookKind.SKY, Studio.SKY_WALLPAPER),
            look(LookKind.PHONE, match, bare.copy(frame = true)).takeIf {
                size.height > size.width * 1.6 && size.height < size.width * 2.6
            },
        )
    }

    /** A look at the size of a thumbnail, where an even border alone would be a hair wide. */
    fun sample(project: ScreenshotProject, background: BackgroundConfiguration): ScreenshotProject {
        val seen = project.visible
        val top = seen.copy(height = min(seen.height, seen.width * MOST_SAMPLED))
        val bare = background.source == BackgroundSource.None
        return project.copy(
            annotations = emptyList(),
            crop = top,
            aspectRatio = if (bare) AspectRatio.AUTO else AspectRatio.TALL,
            background =
                if (bare) background
                else
                    background.copy(
                        padding = min(100.0, background.padding * 2.4),
                        rounding = min(100.0, background.rounding * 1.8),
                    ),
        )
    }

    fun suggested(palette: List<PictureColour>): List<BackgroundSource> {
        val main = palette.firstOrNull()?.colour ?: Rgb(0xF0, 0xF0, 0xF0)
        val lively =
            palette
                .filter { it.share > 0.002 }
                .map { it to it.colour.hsl }
                .filter { (_, hsl) -> hsl.saturation > 0.25 && hsl.light in 0.18..0.86 }
                .maxByOrNull { (found, hsl) -> hsl.saturation * sqrt(sqrt(found.share)) }
                ?.second
        val accent = lively ?: main.hsl
        val colour = lively != null
        val saturation = if (colour) accent.saturation.coerceIn(0.35, 0.72) else 0.04
        fun tone(light: Double, strength: Double = 1.0) =
            Hsl(accent.hue, saturation * strength, light).rgb
        val light = main.hsl.light > 0.5
        val clear =
            if (light) BackgroundSource.Gradient(tone(0.62), tone(0.5), 180)
            else BackgroundSource.Gradient(tone(0.72), tone(0.6), 180)
        return listOf(
                clear,
                BackgroundSource.Color(tone(0.9, 0.7)),
                BackgroundSource.Color(tone(0.8, 0.85)),
                BackgroundSource.Gradient(tone(0.34), tone(0.22), 180),
                BackgroundSource.Color(tone(0.13, 0.6)),
            )
            .distinct()
    }
}

/** Part of the way to another frame. What can't be mixed belongs to the frame it is going to. */
fun BackgroundConfiguration.towards(
    next: BackgroundConfiguration,
    part: Double,
): BackgroundConfiguration {
    fun mix(from: Double, to: Double) = from + (to - from) * part
    return next.copy(
        padding = mix(padding, next.padding),
        rounding = mix(rounding, next.rounding),
        shadow = mix(shadow, next.shadow),
    )
}

data class Hsl(val hue: Double, val saturation: Double, val light: Double) {
    val rgb: Rgb
        get() {
            val chroma = saturation * min(light, 1 - light)
            fun channel(offset: Int): Int {
                val k = (offset + hue / 30) % 12
                val value = light - chroma * max(-1.0, min(min(k - 3, 9 - k), 1.0))
                return (value * 255).roundToInt().coerceIn(0, 255)
            }
            return Rgb(channel(0), channel(8), channel(4))
        }
}

val Rgb.hsl: Hsl
    get() {
        val r = red / 255.0
        val g = green / 255.0
        val b = blue / 255.0
        val most = maxOf(r, g, b)
        val least = minOf(r, g, b)
        val light = (most + least) / 2
        val range = most - least
        if (range == 0.0) return Hsl(0.0, 0.0, light)
        val saturation = range / (1 - kotlin.math.abs(2 * light - 1))
        val hue =
            when (most) {
                r -> ((g - b) / range + 6) % 6
                g -> (b - r) / range + 2
                else -> (r - g) / range + 4
            }
        return Hsl(hue * 60, saturation.coerceIn(0.0, 1.0), light)
    }

val Rgb.bright: Boolean
    get() = 0.2126 * red + 0.7152 * green + 0.0722 * blue > 150
