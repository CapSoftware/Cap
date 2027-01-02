package so.cap.mobile.features.screenshot

import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.util.UUID
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.max
import kotlin.math.min
import so.cap.kit.Annotation
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.BoxHandle
import so.cap.kit.Curves
import so.cap.kit.DeviceStyle
import so.cap.kit.NamedHistory
import so.cap.kit.Pen
import so.cap.kit.PictureMap
import so.cap.kit.Rgb
import so.cap.kit.ScreenshotLook
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect
import so.cap.kit.Screenshots
import so.cap.kit.Snap
import so.cap.kit.SnapLines
import so.cap.kit.centre
import so.cap.kit.coloured
import so.cap.kit.covers
import so.cap.kit.distance
import so.cap.kit.end
import so.cap.kit.fitted
import so.cap.kit.handle
import so.cap.kit.linear
import so.cap.kit.middle
import so.cap.kit.near
import so.cap.kit.recropped
import so.cap.kit.resized
import so.cap.kit.round
import so.cap.kit.shifted
import so.cap.kit.start
import so.cap.kit.straightened
import so.cap.kit.touches
import so.cap.kit.transformed

class ScreenshotEditorModel(
    private val initial: ScreenshotProject,
    private val picture: PictureMap?,
    taste: ScreenshotTaste = ScreenshotTaste(),
    private val onChange: (ScreenshotProject) -> Unit,
    private val onTaste: (ScreenshotTaste) -> Unit = {},
    private val measureText: (Annotation, ScreenshotProject) -> Pair<Double, Double>,
    private val newId: () -> String = { UUID.randomUUID().toString() },
) {
    enum class Feel {
        SNAP,
        PLACE,
        TIDY,
        LEAVE,
        DELETE,
    }

    enum class Grip {
        START,
        MIDDLE,
        END,
    }

    private sealed interface Gesture {
        val id: String?
            get() = null

        data class Creating(override val id: String, val from: AnnotationPoint) : Gesture

        data class Moving(val mark: Annotation, val from: AnnotationPoint) : Gesture {
            override val id = mark.id
        }

        data class Bending(val mark: Annotation, val grip: Grip) : Gesture {
            override val id = mark.id
        }

        data class Resizing(val mark: Annotation, val handle: BoxHandle) : Gesture {
            override val id = mark.id
        }

        data class Turning(val mark: Annotation, val from: AnnotationPoint) : Gesture {
            override val id = mark.id
        }

        data class Pinching(val mark: Annotation) : Gesture {
            override val id = mark.id
        }

        data class Cropping(
            val rect: ScreenshotRect,
            val handle: BoxHandle?,
            val from: AnnotationPoint,
        ) : Gesture
    }

    var history by mutableStateOf(NamedHistory<ScreenshotProject, EditName>(initial))
        private set

    private var draft: ScreenshotProject? by mutableStateOf(null)

    val project: ScreenshotProject
        get() = draft ?: history.current

    /** The project without the change a finger is still making. */
    val finished: ScreenshotProject
        get() = history.current

    var taste by mutableStateOf(taste)
        private set

    /** A page much longer than the screen opens with nothing in hand, so a finger scrolls it. */
    val long: Boolean = initial.visible.let { it.height > it.width * LONG }

    /** Null while there is nothing in hand and a finger moves the picture. */
    var tool: Tool? by mutableStateOf(taste.tool.takeUnless { long })
        private set

    var selected: String? by mutableStateOf(null)
        private set

    var editingText: String? by mutableStateOf(null)
        private set

    var guides by mutableStateOf(Snap.NONE)
        private set

    var cropRatio: Double? by mutableStateOf(null)
        private set

    var onFeel: (Feel) -> Unit = {}

    private var gesture: Gesture? by mutableStateOf(null)
    private var picked = false
    private var lines = SnapLines.NONE

    val unit: Double
        get() = history.current.unit

    val canUndo: Boolean
        get() = history.undoName != null

    val canRedo: Boolean
        get() = history.redoName != null

    val selectedAnnotation: Annotation?
        get() = project.annotations.firstOrNull { it.id == selected }

    val active: String?
        get() = gesture?.id ?: editingText ?: selected

    /** The mark a finger is drawing or moving. */
    val held: String?
        get() = gesture?.id

    val busy: Boolean
        get() = gesture != null

    /** A mark as it stood when it was deleted, for the screen to fade out. */
    class Departed(val project: ScreenshotProject, val id: String, val left: Boolean)

    var departed: Departed? by mutableStateOf(null)
        private set

    val moving: Boolean
        get() = gesture is Gesture.Moving

    // These are derived so that a moving finger wakes only what it changes.
    val leaving: Boolean by derivedStateOf {
        val held = gesture as? Gesture.Moving
        val mark = held?.let { project.annotations.firstOrNull { mark -> mark.id == it.id } }
        mark != null && !project.visible.contains(mark.centre)
    }

    // The finger is placing one exact point, so a closer look at it helps.
    val aiming: Boolean
        get() =
            when (val held = gesture) {
                is Gesture.Creating ->
                    project.annotations
                        .firstOrNull { it.id == held.id }
                        ?.let {
                            it.type != AnnotationType.DRAW &&
                                it.type != AnnotationType.STEP &&
                                it.type != AnnotationType.MAGNIFIER
                        } == true
                is Gesture.Bending,
                is Gesture.Resizing -> true
                is Gesture.Cropping -> held.handle != null
                else -> false
            }

    val kind: MarkKind? by derivedStateOf {
        selectedAnnotation?.kind ?: tool?.let(this.taste::kind)
    }

    val colour: Rgb by derivedStateOf {
        selectedAnnotation?.strokeColor ?: this.taste.colour(kind?.type ?: AnnotationType.ARROW)
    }

    val size: Double? by derivedStateOf {
        kind?.type?.size?.let { group ->
            val mark = selectedAnnotation ?: return@let this.taste.size(group)
            group.place(if (group == MarkSize.ZOOM) mark.zoom else mark.strokeWidth, unit)
        }
    }

    /** On a long page the tool in hand is put down again by choosing it twice. */
    fun choose(tool: Tool) {
        finishText()
        draft = null
        selected = null
        if (long && tool == this.tool) {
            this.tool = null
            return
        }
        if (tool.kinds.isNotEmpty()) remember(taste.copy(tool = tool))
        this.tool = tool
    }

    fun choose(kind: MarkKind) {
        val mark = selectedAnnotation
        val tool = Tool.of(kind)
        remember(taste.copy(kinds = taste.kinds + (tool to kind)))
        if (mark == null) return
        val changed = mark.become(kind)
        if (changed == null) selected = null
        else change(project.replacing(changed), Edit.CHANGE, mark.kind)
    }

    private fun Annotation.become(kind: MarkKind): Annotation? {
        val boxes = setOf(AnnotationType.RECTANGLE, AnnotationType.CIRCLE, AnnotationType.SPOTLIGHT)
        return when {
            kind.mask != null && type == AnnotationType.MASK -> copy(maskType = kind.mask)
            type in boxes && kind.type in boxes ->
                copy(
                    type = kind.type,
                    rotation = if (kind.type == AnnotationType.SPOTLIGHT) 0.0 else rotation,
                )
            else -> null
        }
    }

    fun pick(colour: Rgb) {
        val mark = selectedAnnotation
        val marker = (mark?.type ?: kind?.type) == AnnotationType.HIGHLIGHT
        remember(if (marker) taste.copy(marker = colour) else taste.copy(ink = colour))
        if (mark == null || !mark.type.coloured) return
        if (editingText == mark.id) draft = project.replacing(mark.copy(strokeColor = colour))
        else change(project.replacing(mark.copy(strokeColor = colour)), Edit.COLOUR, mark.kind)
    }

    fun resize(place: Double) {
        val group = kind?.type?.size ?: return
        val mark = selectedAnnotation
        taste = taste.copy(sizes = taste.sizes + (group to place))
        if (mark != null) draft = project.replacing(mark.sized(group.at(place, unit)))
    }

    fun finishResizing() {
        remember(taste)
        val mark = selectedAnnotation ?: return
        if (editingText == null) commit(Edit.SIZE, mark.kind)
    }

    private fun Annotation.sized(value: Double): Annotation {
        val middle = centre
        return when (type) {
            AnnotationType.MAGNIFIER -> copy(zoom = value)
            AnnotationType.STEP -> {
                val side = value * Screenshots.STEP_SCALE
                copy(
                    x = middle.x - side / 2,
                    y = middle.y - side / 2,
                    width = side,
                    height = side,
                    strokeWidth = value,
                )
            }
            AnnotationType.TEXT -> copy(strokeWidth = value).measured(middle)
            else -> copy(strokeWidth = value)
        }
    }

    private fun Annotation.measured(around: AnnotationPoint? = null): Annotation {
        if (type != AnnotationType.TEXT) return this
        val (width, height) = measureText(this, project)
        if (around == null) return copy(width = width, height = height)
        return copy(
            x = around.x - width / 2,
            y = around.y - height / 2,
            width = width,
            height = height,
        )
    }

    private fun remember(next: ScreenshotTaste) {
        taste = next
        onTaste(next)
    }

    fun remember(format: ImageFormat) = remember(taste.copy(format = format))

    private fun created(at: AnnotationPoint, kind: MarkKind): Annotation {
        val type = kind.type
        val size = type.size
        val value = size?.at(taste.size(size), unit) ?: Screenshots.DEFAULT_STROKE
        val mark =
            Annotation(
                id = newId(),
                type = type,
                x = at.x,
                y = at.y,
                width = 0.0,
                height = 0.0,
                strokeColor = taste.colour(type),
                strokeWidth =
                    when (size) {
                        null,
                        MarkSize.ZOOM -> Screenshots.DEFAULT_STROKE
                        else -> value
                    },
                zoom = if (size == MarkSize.ZOOM) value else Screenshots.DEFAULT_ZOOM,
                maskType = kind.mask,
                text = if (type == AnnotationType.TEXT) "" else null,
                points = if (type == AnnotationType.DRAW) listOf(at) else emptyList(),
            )
        return if (type == AnnotationType.STEP) mark.sized(value) else mark
    }

    /** Takes what is under a finger that has started to move. False leaves the drag to the view. */
    fun press(point: AnnotationPoint, reach: Double): Boolean {
        finishText()
        guides = Snap.NONE
        if (tool == Tool.CROP) return pressCrop(point, reach)
        if (tool == Tool.FRAME) return false
        val held = selectedAnnotation
        if (held != null) {
            val grabbed = grabbed(held, point, reach)
            if (grabbed != null) return begin(grabbed)
            val holds = if (picked) held.covers(point, reach) else held.touches(point, reach)
            if (holds) return begin(Gesture.Moving(held, point))
        }
        val kind = tool?.let(taste::kind) ?: return false
        val drawing = kind == MarkKind.PEN || kind == MarkKind.HIGHLIGHTER
        val touched = if (drawing) null else project.touched(point, reach / 2)
        if (touched != null) {
            selected = touched.id
            picked = true
            return begin(Gesture.Moving(touched, point))
        }
        selected = null
        picked = false
        if (kind == MarkKind.TEXT) return false
        val mark = created(point, kind)
        draft = project.adding(mark)
        gesture = Gesture.Creating(mark.id, point)
        lines = SnapLines.of(others(mark.id))
        if (kind == MarkKind.STEP) onFeel(Feel.PLACE)
        return true
    }

    private fun begin(next: Gesture): Boolean {
        gesture = next
        lines = SnapLines.of(others(next.id) + project.visible)
        return true
    }

    private fun others(id: String?): List<ScreenshotRect> =
        project.annotations
            .filter { it.id != id && it.type != AnnotationType.DRAW && !it.type.linear }
            .map { it.bounds }

    private fun grabbed(mark: Annotation, point: AnnotationPoint, reach: Double): Gesture? {
        if (mark.type.linear) {
            val grips =
                mapOf(Grip.END to mark.end, Grip.START to mark.start, Grip.MIDDLE to mark.middle)
            val (grip, at) = grips.minBy { it.value.distance(point) }
            return Gesture.Bending(mark, grip).takeIf { at.distance(point) <= reach }
        }
        val handle = handles(mark).minByOrNull { mark.handle(it).distance(point) } ?: return null
        if (mark.handle(handle).distance(point) > reach) return null
        return if (mark.scales) Gesture.Turning(mark, point) else Gesture.Resizing(mark, handle)
    }

    private val Annotation.scales: Boolean
        get() = type == AnnotationType.TEXT || type == AnnotationType.DRAW

    fun handles(mark: Annotation): List<BoxHandle> =
        when {
            mark.type.linear -> emptyList()
            mark.type.round || mark.scales -> listOf(BoxHandle(1, 1))
            else -> BoxHandle.CORNERS
        }

    fun drag(point: AnnotationPoint, reach: Double, free: Boolean = false) {
        val before = guides
        val left = leaving
        val next =
            when (val held = gesture) {
                is Gesture.Creating -> create(held, point, reach, free)
                is Gesture.Moving -> move(held, point, if (free) 0.0 else reach)
                is Gesture.Bending -> bend(held, point, reach)
                is Gesture.Resizing -> {
                    val at = if (held.mark.rotation == 0.0) snapped(point, reach, free) else point
                    held.mark.resized(held.handle, at, unit * SMALLEST).scaledInk()
                }
                is Gesture.Turning -> turn(held, point)
                is Gesture.Cropping -> {
                    crop(held, point, reach)
                    null
                }
                is Gesture.Pinching,
                null -> null
            }
        if (next != null) draft = project.replacing(next)
        val caught =
            (guides.x != null && guides.x != before.x) || (guides.y != null && guides.y != before.y)
        if (!left && leaving) onFeel(Feel.LEAVE) else if (caught) onFeel(Feel.SNAP)
    }

    private fun Annotation.scaledInk(): Annotation =
        if (type == AnnotationType.STEP) copy(strokeWidth = width / Screenshots.STEP_SCALE)
        else this

    private fun snapped(point: AnnotationPoint, reach: Double, free: Boolean): AnnotationPoint {
        if (free) {
            guides = Snap.NONE
            return point
        }
        val near = ScreenshotRect(point.x - reach * 4, point.y - reach * 4, reach * 8, reach * 8)
        val edges = picture?.edges(near, point, reach) ?: SnapLines.NONE
        val snap = lines.near(point, reach)
        val fine = edges.near(point, reach)
        guides = snap
        return AnnotationPoint(
            point.x + if (snap.x != null) snap.dx else fine.dx,
            point.y + if (snap.y != null) snap.dy else fine.dy,
        )
    }

    private fun create(
        held: Gesture.Creating,
        point: AnnotationPoint,
        reach: Double,
        free: Boolean,
    ): Annotation? {
        val mark = project.annotations.firstOrNull { it.id == held.id } ?: return null
        val from = held.from
        return when (mark.type) {
            AnnotationType.DRAW -> mark.copy(points = mark.points + point)
            AnnotationType.STEP ->
                mark.copy(x = point.x - mark.width / 2, y = point.y - mark.height / 2)
            AnnotationType.MAGNIFIER -> {
                val radius = max(from.distance(point), unit * LENS / 2)
                mark.copy(
                    x = from.x - radius,
                    y = from.y - radius,
                    width = radius * 2,
                    height = radius * 2,
                )
            }
            AnnotationType.ARROW,
            AnnotationType.LINE -> {
                val end = straightened(from, point)
                mark.copy(width = end.x - from.x, height = end.y - from.y)
            }
            AnnotationType.HIGHLIGHT -> highlight(mark, from, point)
            else -> {
                val at = snapped(point, reach, free)
                mark.copy(width = at.x - from.x, height = at.y - from.y)
            }
        }
    }

    // Dragging along writing marks the whole line, however unsteady the finger is.
    private fun highlight(
        mark: Annotation,
        from: AnnotationPoint,
        point: AnnotationPoint,
    ): Annotation {
        val line = picture?.textLine(min(from.x, point.x), max(from.x, point.x), from.y)
        if (line != null && abs(point.y - from.y) < line.height * 1.6) {
            return mark.copy(
                x = min(from.x, point.x),
                y = line.y,
                width = abs(point.x - from.x),
                height = line.height,
            )
        }
        val tall = abs(point.y - from.y)
        val height = max(tall, unit * STRIP)
        return mark.copy(
            x = min(from.x, point.x),
            y = if (tall < height) from.y - height / 2 else min(from.y, point.y),
            width = abs(point.x - from.x),
            height = height,
        )
    }

    private fun move(held: Gesture.Moving, point: AnnotationPoint, reach: Double): Annotation {
        val moved = held.mark.moved(point.x - held.from.x, point.y - held.from.y)
        if (reach == 0.0 || held.mark.type == AnnotationType.DRAW) {
            guides = Snap.NONE
            return moved
        }
        guides = lines.near(moved.bounds, reach)
        return moved.moved(guides.dx, guides.dy)
    }

    private fun bend(held: Gesture.Bending, point: AnnotationPoint, reach: Double): Annotation {
        val mark = held.mark
        return when (held.grip) {
            Grip.START -> {
                val at = if (mark.bend == null) straightened(mark.end, point) else point
                mark
                    .copy(
                        x = at.x,
                        y = at.y,
                        width = mark.end.x - at.x,
                        height = mark.end.y - at.y,
                    )
                    .carrying(mark)
            }
            Grip.END -> {
                val at = if (mark.bend == null) straightened(mark.start, point) else point
                mark.copy(width = at.x - mark.x, height = at.y - mark.y).carrying(mark)
            }
            Grip.MIDDLE -> {
                val bent = Curves.straightened(mark.start, mark.end, point, reach)
                if (bent == null && selectedAnnotation?.bend != null) onFeel(Feel.SNAP)
                mark.copy(bend = bent)
            }
        }
    }

    // Moving one end keeps the curve's shape by turning and scaling the bend with the line.
    private fun Annotation.carrying(before: Annotation): Annotation {
        val bend = before.bend ?: return this
        val length = before.start.distance(before.end)
        if (length == 0.0) return this
        val ax = before.width / length
        val ay = before.height / length
        val dx = bend.x - before.x
        val dy = bend.y - before.y
        val along = (dx * ax + dy * ay) / length
        val aside = (dy * ax - dx * ay) / length
        return copy(
            bend =
                AnnotationPoint(
                    x + width * along - height * aside,
                    y + height * along + width * aside,
                )
        )
    }

    private fun turn(held: Gesture.Turning, point: AnnotationPoint): Annotation {
        val centre = held.mark.centre
        val before = max(1.0, held.from.distance(centre))
        val scale = point.distance(centre) / before
        val degrees = degrees(centre, point) - degrees(centre, held.from)
        return pinched(held.mark, centre, scale, degrees)
    }

    private fun degrees(centre: AnnotationPoint, point: AnnotationPoint): Double =
        Math.toDegrees(atan2(point.y - centre.y, point.x - centre.x))

    private fun pinched(
        mark: Annotation,
        around: AnnotationPoint,
        scale: Double,
        degrees: Double,
    ): Annotation {
        val group = mark.type.size
        val scalesInk = mark.type == AnnotationType.TEXT || mark.type == AnnotationType.STEP
        val limited =
            if (group != null && scalesInk)
                scale.coerceIn(
                    group.at(0.0, unit) / mark.strokeWidth * 0.8,
                    group.at(1.0, unit) / mark.strokeWidth * 2.4,
                )
            else scale
        val changed = mark.transformed(around, limited, degrees, unit * SMALLEST)
        return if (mark.type == AnnotationType.TEXT) changed.measured(changed.centre) else changed
    }

    fun beginPinch(): Boolean {
        val held = gesture
        if (held == null || held is Gesture.Creating || held is Gesture.Cropping) return false
        val mark = project.annotations.firstOrNull { it.id == held.id } ?: return false
        return begin(Gesture.Pinching(mark))
    }

    fun pinch(around: AnnotationPoint, to: AnnotationPoint, scale: Double, degrees: Double) {
        val held = gesture as? Gesture.Pinching ?: return
        val changed =
            pinched(held.mark, around, scale, degrees).moved(to.x - around.x, to.y - around.y)
        draft = project.replacing(changed)
    }

    fun cancel() {
        val held = gesture
        gesture = null
        guides = Snap.NONE
        draft = null
        if (held is Gesture.Creating) selected = null
    }

    fun release() {
        val held = gesture ?: return
        gesture = null
        guides = Snap.NONE
        val next = draft ?: return
        val mark = held.id?.let { id -> next.annotations.firstOrNull { it.id == id } }
        when (held) {
            is Gesture.Creating -> finish(mark ?: return)
            is Gesture.Cropping -> commit(Edit.CROP)
            is Gesture.Moving ->
                if (mark != null && !next.visible.contains(mark.centre)) remove(mark, left = true)
                else commit(Edit.MOVE, held.mark.kind)
            is Gesture.Bending,
            is Gesture.Resizing,
            is Gesture.Turning,
            is Gesture.Pinching -> commit(Edit.RESHAPE, mark?.kind)
        }
    }

    private fun finish(mark: Annotation) {
        val box = mark.bounds
        val flat = !mark.type.linear && min(box.width, box.height) < unit * SMALLEST / 4
        val tiny = flat || max(box.width, box.height) < unit * SMALLEST / 2
        if (tiny && mark.type != AnnotationType.DRAW) {
            draft = null
            return
        }
        if (mark.type == AnnotationType.DRAW) {
            val drawn = mark.copy(points = Pen.smoothed(mark.points, unit))
            change(project.replacing(drawn), Edit.ADD, mark.kind)
            val tidy = Pen.tidied(drawn, unit) ?: return
            change(project.replacing(tidy), Edit.TIDY, tidy.kind)
            select(tidy.id, false)
            onFeel(Feel.TIDY)
            return
        }
        val upright =
            if (mark.type.linear) mark
            else mark.copy(x = box.x, y = box.y, width = box.width, height = box.height)
        change(project.replacing(upright), Edit.ADD, mark.kind)
        select(mark.id, false)
    }

    private fun select(id: String?, byHand: Boolean) {
        selected = id
        picked = byHand
    }

    fun tap(point: AnnotationPoint, reach: Double) {
        if (editingText != null) {
            finishText()
            return
        }
        val touched = project.touched(point, reach)
        if (tool == null) {
            select((touched ?: project.topmost(point, reach / 2))?.id, true)
            return
        }
        val kind = tool?.let(taste::kind) ?: return
        val hit =
            when {
                touched != null -> touched
                kind == MarkKind.TEXT || kind == MarkKind.STEP || kind == MarkKind.MAGNIFIER -> null
                else -> project.topmost(point, reach / 2)
            }
        if (hit != null) {
            val again = hit.id == selected && picked
            select(hit.id, true)
            if (hit.type == AnnotationType.TEXT && (again || kind == MarkKind.TEXT))
                editingText = hit.id
            return
        }
        if (kind == MarkKind.TEXT) {
            val mark = created(point, kind).measured()
            draft = project.adding(mark.copy(y = point.y - mark.height / 2))
            select(mark.id, true)
            editingText = mark.id
            return
        }
        val had = selected != null
        select(null, false)
        if (kind == MarkKind.STEP) place(created(point, kind), selecting = false)
        else if (kind != MarkKind.MAGNIFIER || !had)
            placed(kind, point)?.let { place(it, selecting = true) }
    }

    private fun placed(kind: MarkKind, point: AnnotationPoint): Annotation? {
        val mark = created(point, kind)
        return when (kind) {
            MarkKind.MAGNIFIER -> mark.boxed(point, unit * LENS, unit * LENS)
            MarkKind.HIGHLIGHTER,
            MarkKind.BLUR,
            MarkKind.PIXELATE -> {
                val run = picture?.textRun(point) ?: return null
                val spare = if (kind == MarkKind.HIGHLIGHTER) unit * 1.5 else unit * 3
                mark.copy(
                    x = run.x - spare,
                    y = run.y - spare,
                    width = run.width + 2 * spare,
                    height = run.height + 2 * spare,
                )
            }
            else -> null
        }
    }

    private fun Annotation.boxed(centre: AnnotationPoint, width: Double, height: Double) =
        copy(
            x = centre.x - width / 2,
            y = centre.y - height / 2,
            width = width,
            height = height,
        )

    private fun place(mark: Annotation, selecting: Boolean) {
        change(project.adding(mark), Edit.ADD, mark.kind)
        if (selecting) select(mark.id, false)
        onFeel(Feel.PLACE)
    }

    /** Adds the chosen mark without drawing it, for people who don't use a finger to point. */
    fun addInMiddle() {
        val kind = tool?.let(taste::kind) ?: return
        finishText()
        val area = project.visible
        val middle = area.centre
        if (kind == MarkKind.TEXT) {
            tap(middle, 0.0)
            return
        }
        val mark = created(middle, kind)
        val side = min(area.width, area.height) * 0.4
        val made =
            when {
                kind == MarkKind.STEP -> mark
                kind == MarkKind.PEN ->
                    mark.copy(
                        points =
                            listOf(
                                AnnotationPoint(middle.x - side / 2, middle.y),
                                AnnotationPoint(middle.x + side / 2, middle.y),
                            )
                    )
                mark.type.linear ->
                    mark.copy(
                        x = middle.x - side / 2,
                        y = middle.y + side / 2,
                        width = side,
                        height = -side,
                    )
                kind == MarkKind.MAGNIFIER -> mark.boxed(middle, unit * LENS, unit * LENS)
                else -> mark.boxed(middle, side, side / 2)
            }
        place(made, selecting = true)
    }

    fun type(text: String) {
        val mark = project.annotations.firstOrNull { it.id == editingText } ?: return
        val typed = mark.copy(text = text).measured()
        val spare = project.visible.right - unit * EDGE - typed.bounds.right
        val fits = typed.rotation != 0.0 || spare >= 0
        draft = project.replacing(if (fits) typed else typed.moved(spare, 0.0).kept())
    }

    private fun Annotation.kept(): Annotation = copy(x = max(x, project.visible.x + unit * EDGE))

    fun edit(id: String) {
        finishText()
        select(id, true)
        editingText = id
    }

    fun finishText() {
        val id = editingText ?: return
        editingText = null
        val next = draft ?: return
        val mark = next.annotations.firstOrNull { it.id == id }
        val before = history.current.annotations.any { it.id == id }
        if (mark == null || mark.text.isNullOrBlank()) {
            draft = null
            if (selected == id) selected = null
            if (before) change(history.current.removing(id), Edit.DELETE, MarkKind.TEXT)
            return
        }
        change(next, if (before) Edit.WORDS else Edit.ADD, MarkKind.TEXT)
        if (!before) picked = false
    }

    fun select(id: String?) {
        finishText()
        select(id, true)
    }

    fun nudge(id: String, dx: Double, dy: Double) {
        val mark = project.annotations.firstOrNull { it.id == id } ?: return
        change(project.replacing(mark.moved(dx, dy)), Edit.MOVE, mark.kind)
    }

    fun grow(id: String, scale: Double) {
        val mark = project.annotations.firstOrNull { it.id == id } ?: return
        change(
            project.replacing(pinched(mark, mark.centre, scale, 0.0)),
            Edit.RESHAPE,
            mark.kind,
        )
    }

    fun duplicate(id: String) {
        finishText()
        val mark = project.annotations.firstOrNull { it.id == id } ?: return
        val area = project.visible
        val step = unit * STEP_ASIDE
        val dx = if (mark.bounds.right + step > area.right) -step else step
        val dy = if (mark.bounds.bottom + step > area.bottom) -step else step
        val copy = mark.moved(dx, dy).copy(id = newId())
        change(project.adding(copy), Edit.DUPLICATE, mark.kind)
        select(copy.id, true)
        onFeel(Feel.PLACE)
    }

    fun delete(id: String) {
        remove(project.annotations.firstOrNull { it.id == id } ?: return, left = false)
        onFeel(Feel.DELETE)
    }

    private fun remove(mark: Annotation, left: Boolean) {
        val id = mark.id
        departed = Departed(project, id, left)
        if (selected == id) selected = null
        editingText = editingText?.takeUnless { it == id }
        draft = null
        change(history.current.removing(id), Edit.DELETE, mark.kind)
    }

    fun deleteSelected() {
        selected?.let(::delete)
    }

    private fun pressCrop(point: AnnotationPoint, reach: Double): Boolean {
        val rect = project.visible
        val handle =
            listOf(BoxHandle.CORNERS, BoxHandle.EDGES).firstNotNullOfOrNull { handles ->
                handles
                    .map { it to cropDistance(rect, it, point) }
                    .filter { it.second <= reach }
                    .minByOrNull { it.second }
                    ?.first
            }
        if (handle == null && (rect == project.whole || !rect.contains(point))) return false
        gesture = Gesture.Cropping(rect, handle, point)
        return true
    }

    /** Brings an edge of the crop to the finger from wherever on a long page it is. */
    fun pull(edge: BoxHandle, point: AnnotationPoint) {
        val rect = project.visible
        val from =
            AnnotationPoint(
                rect.centre.x + edge.x * rect.width / 2,
                rect.centre.y + edge.y * rect.height / 2,
            )
        gesture = Gesture.Cropping(rect, edge, from)
        crop(gesture as Gesture.Cropping, point, 0.0)
    }

    private fun cropDistance(
        rect: ScreenshotRect,
        handle: BoxHandle,
        point: AnnotationPoint,
    ): Double {
        val x = rect.centre.x + handle.x * rect.width / 2
        val y = rect.centre.y + handle.y * rect.height / 2
        return when {
            handle.x == 0 ->
                if (point.x in rect.x..rect.right) abs(point.y - y) else Double.POSITIVE_INFINITY
            handle.y == 0 ->
                if (point.y in rect.y..rect.bottom) abs(point.x - x) else Double.POSITIVE_INFINITY
            else -> AnnotationPoint(x, y).distance(point)
        }
    }

    private fun crop(held: Gesture.Cropping, point: AnnotationPoint, reach: Double) {
        val whole = project.whole
        val handle = held.handle
        if (handle == null) {
            guides = Snap.NONE
            val moved = held.rect.shifted(point.x - held.from.x, point.y - held.from.y, whole)
            draft = project.cropping(moved)
            return
        }
        // The finger rarely lands exactly on the edge, so the edge keeps its distance to it.
        val at =
            AnnotationPoint(
                point.x + held.rect.centre.x + handle.x * held.rect.width / 2 - held.from.x,
                point.y + held.rect.centre.y + handle.y * held.rect.height / 2 - held.from.y,
            )
        val snap =
            if (cropRatio == null) cropLines(at, handle, reach).near(at, reach) else Snap.NONE
        guides =
            Snap(snap.dx, snap.dy, snap.x.takeIf { handle.x != 0 }, snap.y.takeIf { handle.y != 0 })
        draft =
            project.cropping(
                held.rect.recropped(
                    handle,
                    snap.apply(at),
                    cropRatio,
                    whole,
                    smallestCrop,
                )
            )
    }

    private fun cropLines(
        at: AnnotationPoint,
        handle: BoxHandle,
        reach: Double,
    ): SnapLines {
        val rect = project.visible
        val edges = picture?.edges(rect, at, reach) ?: SnapLines.NONE
        return SnapLines(
            if (handle.x == 0) emptyList() else edges.vertical + listOf(0.0, project.whole.right),
            if (handle.y == 0) emptyList()
            else
                edges.horizontal +
                    listOfNotNull(
                        0.0,
                        project.whole.bottom,
                        statusBarBottom?.toDouble(),
                        navigationBarTop?.toDouble(),
                    ),
        )
    }

    fun cropTo(ratio: Double?) {
        cropRatio = ratio
        ratio ?: return
        change(project.cropping(project.visible.fitted(ratio)), Edit.CROP)
    }

    fun cropTo(rect: ScreenshotRect) {
        cropRatio = null
        change(project.cropping(rect), Edit.CROP)
    }

    /** Takes a little off one side, for people who don't use a finger to point. */
    fun trim(edge: BoxHandle) {
        val rect = project.visible
        val step = unit * TRIM
        val at =
            AnnotationPoint(
                rect.centre.x + edge.x * (rect.width / 2 - step),
                rect.centre.y + edge.y * (rect.height / 2 - step),
            )
        val trimmed = rect.recropped(edge, at, cropRatio, project.whole, smallestCrop)
        change(project.cropping(trimmed), Edit.CROP)
    }

    private val smallestCrop: Double
        get() = max(Screenshots.MIN_CROP, unit * SMALLEST * 2)

    fun resetCrop() {
        cropRatio = null
        change(project.cropping(null), Edit.CROP)
    }

    val statusBarBottom: Int? by lazy {
        initial.insets
            ?.takeIf { it.statusBar in 1 until it.height }
            ?.let { initial.statusBar?.bar?.bottom?.toInt() } ?: picture?.statusBarBottom
    }

    val navigationBarTop: Int? by lazy { picture?.navigationBarTop }

    val withoutStatusBar: ScreenshotRect?
        get() {
            val rect = project.visible
            val top = statusBarBottom?.toDouble()?.takeIf { it > rect.y } ?: return null
            return rect.copy(y = top, height = rect.bottom - top).takeIf { it.usable }
        }

    val withoutNavigationBar: ScreenshotRect?
        get() {
            val rect = project.visible
            val bottom = navigationBarTop?.toDouble()?.takeIf { it < rect.bottom } ?: return null
            return rect.copy(height = bottom - rect.y).takeIf { it.usable }
        }

    // Bars at the ends of a phone's screen aren't borders, so they go first.
    val evened: ScreenshotRect?
        get() {
            if (withoutStatusBar != null || withoutNavigationBar != null) return null
            return picture?.evenBorders(project.visible)?.takeIf {
                it.usable && it.rounded() != project.visible.rounded()
            }
        }

    private val ScreenshotRect.usable: Boolean
        get() = width >= Screenshots.MIN_CROP && height >= Screenshots.MIN_CROP

    val canCleanStatusBar: Boolean
        get() {
            val current = project
            val insets = current.insets ?: return false
            if (insets.statusBar !in 1 until insets.height) return false
            val bar = current.statusBar?.bar ?: return false
            val crop = current.visible
            return bar.right > crop.x &&
                bar.x < crop.right &&
                bar.bottom > crop.y &&
                bar.y < crop.bottom
        }

    fun changeDevice(device: DeviceStyle) {
        val background = project.background
        val cleans = device.cleanStatusBar != background.device.cleanStatusBar
        if (cleans && !canCleanStatusBar) return
        change(
            project.copy(background = background.copy(device = device)),
            if (cleans) Edit.STATUS_BAR else Edit.FRAME,
        )
    }

    fun use(look: ScreenshotLook) =
        change(
            project.copy(
                background =
                    look.background.copy(
                        device =
                            look.background.device.copy(
                                cleanStatusBar = project.background.device.cleanStatusBar
                            )
                    )
            ),
            Edit.FRAME,
        )

    fun change(next: ScreenshotProject, edit: Edit = Edit.FRAME, kind: MarkKind? = null) {
        draft = null
        val updated = history.applying(next, EditName(edit, kind))
        if (updated === history) return
        history = updated
        onChange(updated.current)
    }

    private fun commit(edit: Edit, kind: MarkKind? = null) {
        val next = draft ?: return
        change(next, edit, kind)
    }

    fun adjust(next: ScreenshotProject) {
        draft = next
    }

    fun finishAdjusting() = commit(Edit.FRAME)

    fun dropAdjusting() {
        draft = null
    }

    fun undo(): EditName? {
        finishText()
        val name = history.undoName
        return name.takeIf { restore(history.undone()) }
    }

    fun redo(): EditName? {
        finishText()
        val name = history.redoName
        return name.takeIf { restore(history.redone()) }
    }

    private fun restore(next: NamedHistory<ScreenshotProject, EditName>?): Boolean {
        next ?: return false
        draft = null
        gesture = null
        guides = Snap.NONE
        history = next
        selected = selected?.takeIf { id -> next.current.annotations.any { it.id == id } }
        onChange(next.current)
        return true
    }

    private companion object {
        const val SMALLEST = 14.0
        const val LONG = 3
        const val LENS = 110.0
        const val STRIP = 18.0
        const val EDGE = 8.0
        const val STEP_ASIDE = 14.0
        const val TRIM = 20.0
    }
}
