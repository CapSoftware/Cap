package so.cap.mobile.features.screenshot

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.util.UUID
import kotlin.math.abs
import so.cap.kit.Annotation
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.DeviceStyle
import so.cap.kit.MaskType
import so.cap.kit.Rgb
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect
import so.cap.kit.Screenshots
import so.cap.kit.UndoHistory
import so.cap.mobile.R

class ScreenshotEditorModel(
    initial: ScreenshotProject,
    private val onChange: (ScreenshotProject) -> Unit,
    private val measureText: (Annotation) -> Pair<Double, Double>,
    private val newId: () -> String = { UUID.randomUUID().toString() },
) {
    enum class Tool(
        @DrawableRes val icon: Int,
        @StringRes val label: Int,
        val type: AnnotationType?,
    ) {
        SELECT(R.drawable.ic_near_me, R.string.screenshot_tool_select, null),
        ARROW(R.drawable.ic_north_east, R.string.screenshot_tool_arrow, AnnotationType.ARROW),
        RECTANGLE(
            R.drawable.ic_crop_square,
            R.string.screenshot_tool_rectangle,
            AnnotationType.RECTANGLE,
        ),
        CIRCLE(R.drawable.ic_circle, R.string.screenshot_tool_circle, AnnotationType.CIRCLE),
        TEXT(R.drawable.ic_text_fields, R.string.screenshot_tool_text, AnnotationType.TEXT),
        DRAW(R.drawable.ic_draw, R.string.screenshot_tool_draw, AnnotationType.DRAW),
        HIGHLIGHT(
            R.drawable.ic_border_color,
            R.string.screenshot_tool_highlight,
            AnnotationType.HIGHLIGHT,
        ),
        BLUR(R.drawable.ic_blur_on, R.string.screenshot_tool_blur, AnnotationType.MASK),
        PIXELATE(R.drawable.ic_grid_on, R.string.screenshot_tool_pixelate, AnnotationType.MASK),
        CROP(R.drawable.ic_crop, R.string.screenshot_tool_crop, null),
        STYLE(R.drawable.ic_palette, R.string.screenshot_tool_style, null),
    }

    private enum class ArrowEnd {
        START,
        END,
    }

    private sealed interface Gesture {
        data class Creating(val id: String) : Gesture

        data class Moving(val id: String, val last: AnnotationPoint) : Gesture

        data class ResizingArrow(val id: String, val end: ArrowEnd) : Gesture

        data class Cropping(val anchor: AnnotationPoint) : Gesture
    }

    var history by mutableStateOf(UndoHistory(initial))
        private set

    private var draft: ScreenshotProject? by mutableStateOf(null)

    val project: ScreenshotProject
        get() = draft ?: history.current

    val shown: ScreenshotProject
        get() = if (gesture is Gesture.Cropping) history.current else project

    var tool by mutableStateOf(Tool.ARROW)
        private set

    var panel: Tool? by mutableStateOf(null)
        private set

    var color by mutableStateOf(Screenshots.DEFAULT_COLOR)
        private set

    var strokeWidth by mutableStateOf(Screenshots.DEFAULT_STROKE)
        private set

    var selected: String? by mutableStateOf(null)
        private set

    var editingText: String? by mutableStateOf(null)
        private set

    private var gesture: Gesture? by mutableStateOf(null)

    val canUndo: Boolean
        get() = history.canUndo

    val canRedo: Boolean
        get() = history.canRedo

    val selectedAnnotation: Annotation?
        get() = project.annotations.firstOrNull { it.id == selected }

    fun choose(tool: Tool) {
        finishText()
        this.tool = tool
        panel = tool.takeUnless { it == Tool.SELECT }
        val chosen = selectedAnnotation
        if (chosen != null && !tool.manipulates(chosen)) selected = null
        if (tool == Tool.HIGHLIGHT) color = Screenshots.HIGHLIGHT_COLOR
        else if (color == Screenshots.HIGHLIGHT_COLOR && tool.type != null)
            color = Screenshots.DEFAULT_COLOR
    }

    fun closePanel() {
        finishText()
        panel = null
    }

    fun pick(color: Rgb) {
        this.color = color
        val annotation = selectedAnnotation ?: return
        change(project.replacing(annotation.copy(strokeColor = color)))
    }

    fun stroke(width: Double) {
        strokeWidth = width
        val annotation = selectedAnnotation ?: return
        change(project.replacing(sized(annotation.copy(strokeWidth = width))))
    }

    fun press(point: AnnotationPoint, slop: Double) {
        finishText()
        val current = project
        if (tool == Tool.CROP) {
            gesture = Gesture.Cropping(point)
            return
        }
        if (tool == Tool.STYLE) return
        val arrow = selectedAnnotation?.takeIf { it.type == AnnotationType.ARROW }
        if (arrow != null && tool.manipulates(arrow)) {
            val end = arrowEndAt(arrow, point, slop * 1.5)
            if (end != null) {
                gesture = Gesture.ResizingArrow(arrow.id, end)
                return
            }
        }
        val chosen = selectedAnnotation
        if (chosen != null && tool.manipulates(chosen) && chosen.hit(point, slop)) {
            gesture = Gesture.Moving(chosen.id, point)
            return
        }
        val hit = current.topmost(point, slop)
        if (hit != null && tool.manipulates(hit)) {
            selected = hit.id
            gesture = Gesture.Moving(hit.id, point)
            return
        }
        if (tool == Tool.SELECT || tool == Tool.TEXT) return
        val type = tool.type ?: return
        val annotation =
            Annotation(
                id = newId(),
                type = type,
                x = point.x,
                y = point.y,
                width = 0.0,
                height = 0.0,
                strokeColor = color,
                strokeWidth = strokeWidth,
                maskType =
                    when (tool) {
                        Tool.BLUR -> MaskType.BLUR
                        Tool.PIXELATE -> MaskType.PIXELATE
                        else -> null
                    },
                points = if (type == AnnotationType.DRAW) listOf(point) else emptyList(),
            )
        draft = current.adding(annotation)
        gesture = Gesture.Creating(annotation.id)
    }

    fun drag(point: AnnotationPoint) {
        val current = project
        when (val active = gesture) {
            is Gesture.Creating -> {
                val annotation = current.annotations.firstOrNull { it.id == active.id } ?: return
                draft =
                    current.replacing(
                        if (annotation.type == AnnotationType.DRAW)
                            annotation.copy(points = annotation.points + point)
                        else
                            annotation.copy(
                                width = point.x - annotation.x,
                                height = point.y - annotation.y,
                            )
                    )
            }
            is Gesture.Moving -> {
                val annotation = current.annotations.firstOrNull { it.id == active.id } ?: return
                draft =
                    current.replacing(
                        annotation.moved(point.x - active.last.x, point.y - active.last.y)
                    )
                gesture = active.copy(last = point)
            }
            is Gesture.ResizingArrow -> {
                val annotation = current.annotations.firstOrNull { it.id == active.id } ?: return
                draft =
                    current.replacing(
                        when (active.end) {
                            ArrowEnd.START -> {
                                val endX = annotation.x + annotation.width
                                val endY = annotation.y + annotation.height
                                annotation.copy(
                                    x = point.x,
                                    y = point.y,
                                    width = endX - point.x,
                                    height = endY - point.y,
                                )
                            }
                            ArrowEnd.END ->
                                annotation.copy(
                                    width = point.x - annotation.x,
                                    height = point.y - annotation.y,
                                )
                        }
                    )
            }
            is Gesture.Cropping -> {
                val width = abs(point.x - active.anchor.x)
                val height = abs(point.y - active.anchor.y)
                draft =
                    if (width < Screenshots.MIN_CROP || height < Screenshots.MIN_CROP) null
                    else
                        history.current.cropping(
                            ScreenshotRect(
                                minOf(active.anchor.x, point.x),
                                minOf(active.anchor.y, point.y),
                                width,
                                height,
                            )
                        )
            }
            null -> Unit
        }
    }

    fun release() {
        val active = gesture
        gesture = null
        val next = draft ?: return
        draft = null
        if (active is Gesture.Creating) {
            val annotation = next.annotations.firstOrNull { it.id == active.id } ?: return
            val box = annotation.bounds
            if (maxOf(box.width, box.height) < Screenshots.MIN_ANNOTATION) return
            change(next)
            selected = annotation.id
            return
        }
        change(next)
    }

    fun tap(point: AnnotationPoint, slop: Double) {
        if (tool == Tool.TEXT) {
            val existing = project.topmost(point, slop)?.takeIf { it.type == AnnotationType.TEXT }
            if (existing != null) {
                selected = existing.id
                editingText = existing.id
                return
            }
            val annotation =
                Annotation(
                    id = newId(),
                    type = AnnotationType.TEXT,
                    x = point.x,
                    y = point.y,
                    width = 0.0,
                    height = 0.0,
                    strokeColor = color,
                    strokeWidth = strokeWidth,
                    text = "",
                )
            draft = project.adding(annotation)
            selected = annotation.id
            editingText = annotation.id
            return
        }
        val hit = project.topmost(point, slop)
        selected =
            when {
                hit != null && tool.manipulates(hit) -> hit.id
                tool == Tool.SELECT -> hit?.id
                else -> null
            }
    }

    private fun Tool.manipulates(annotation: Annotation): Boolean =
        when (this) {
            Tool.SELECT -> true
            Tool.BLUR,
            Tool.PIXELATE -> annotation.type == AnnotationType.MASK
            else -> annotation.type == type
        }

    private fun arrowEndAt(
        annotation: Annotation,
        point: AnnotationPoint,
        slop: Double,
    ): ArrowEnd? {
        val endX = annotation.x + annotation.width
        val endY = annotation.y + annotation.height
        val startDistance = distance(point.x, point.y, annotation.x, annotation.y)
        val endDistance = distance(point.x, point.y, endX, endY)
        return when {
            endDistance <= slop * slop && endDistance <= startDistance -> ArrowEnd.END
            startDistance <= slop * slop -> ArrowEnd.START
            else -> null
        }
    }

    private fun distance(x1: Double, y1: Double, x2: Double, y2: Double): Double {
        val dx = x1 - x2
        val dy = y1 - y2
        return dx * dx + dy * dy
    }

    fun type(text: String) {
        val id = editingText ?: return
        val annotation = project.annotations.firstOrNull { it.id == id } ?: return
        draft = project.replacing(sized(annotation.copy(text = text)))
    }

    private fun sized(annotation: Annotation): Annotation {
        if (annotation.type != AnnotationType.TEXT) return annotation
        val (width, height) = measureText(annotation)
        return annotation.copy(width = width, height = height)
    }

    fun finishText() {
        val id = editingText ?: return
        editingText = null
        val next = draft ?: return
        draft = null
        val annotation = next.annotations.firstOrNull { it.id == id }
        if (annotation == null || annotation.text.isNullOrBlank()) {
            change(next.removing(id))
            if (selected == id) selected = null
            return
        }
        change(next)
    }

    fun deleteSelected() {
        val id = selected ?: return
        selected = null
        if (editingText == id) {
            editingText = null
            draft = null
        }
        change(project.removing(id))
    }

    fun resetCrop() = change(project.cropping(null))

    val canCleanStatusBar: Boolean
        get() {
            val current = project
            val insets = current.insets ?: return false
            if (insets.statusBar !in 1 until insets.height) return false
            val bar = current.statusBar?.bar ?: return false
            val crop = current.visible
            return bar.right > crop.x &&
                bar.x < crop.x + crop.width &&
                bar.bottom > crop.y &&
                bar.y < crop.y + crop.height
        }

    fun changeDevice(device: DeviceStyle) {
        val background = project.background
        if (device.cleanStatusBar != background.device.cleanStatusBar && !canCleanStatusBar) return
        change(project.copy(background = background.copy(device = device)))
    }

    fun change(next: ScreenshotProject) {
        draft = null
        val updated = history.applying(next)
        if (updated === history) return
        history = updated
        onChange(updated.current)
    }

    fun adjust(next: ScreenshotProject) {
        draft = next
    }

    fun finishAdjusting() {
        val next = draft ?: return
        draft = null
        change(next)
    }

    fun undo() = restore(history.undone())

    fun redo() = restore(history.redone())

    private fun restore(next: UndoHistory<ScreenshotProject>?) {
        next ?: return
        draft = null
        editingText = null
        gesture = null
        history = next
        selected = selected?.takeIf { id -> next.current.annotations.any { it.id == id } }
        onChange(next.current)
    }
}
