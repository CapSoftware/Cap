package so.cap.mobile.features.screenshot

import android.content.Context
import android.content.SharedPreferences
import androidx.core.content.edit
import so.cap.kit.Rgb

class ScreenshotPreferences(context: Context) {
    private val stored: SharedPreferences =
        context.getSharedPreferences("screenshot-editor", Context.MODE_PRIVATE)

    var taste: ScreenshotTaste
        get() {
            val usual = ScreenshotTaste()
            return ScreenshotTaste(
                tool = Tool.entries.named(TOOL)?.takeIf { it.kinds.isNotEmpty() } ?: usual.tool,
                kinds =
                    Tool.entries
                        .mapNotNull { tool ->
                            tool.kinds.named(KIND + tool.name)?.let { tool to it }
                        }
                        .toMap(),
                ink = colour(INK) ?: usual.ink,
                marker = colour(MARKER) ?: usual.marker,
                sizes =
                    MarkSize.entries
                        .filter { stored.contains(SIZE + it.name) }
                        .associateWith {
                            stored.getFloat(SIZE + it.name, it.usual.toFloat()).toDouble()
                        },
                format = ImageFormat.entries.named(FORMAT) ?: usual.format,
            )
        }
        set(value) = stored.edit {
            putString(TOOL, value.tool.name)
            for ((tool, kind) in value.kinds) putString(KIND + tool.name, kind.name)
            putInt(INK, value.ink.argb)
            putInt(MARKER, value.marker.argb)
            for ((size, place) in value.sizes) putFloat(SIZE + size.name, place.toFloat())
            putString(FORMAT, value.format.name)
        }

    private fun <T : Enum<T>> List<T>.named(key: String): T? {
        val name = stored.getString(key, null)
        return firstOrNull { it.name == name }
    }

    private fun colour(key: String): Rgb? {
        if (!stored.contains(key)) return null
        val value = stored.getInt(key, 0)
        return Rgb(value shr 16 and 0xFF, value shr 8 and 0xFF, value and 0xFF)
    }

    private companion object {
        const val TOOL = "tool"
        const val KIND = "kind-"
        const val INK = "ink"
        const val MARKER = "marker"
        const val SIZE = "size-"
        const val FORMAT = "format"
    }
}
