package so.cap.mobile.features.screenshot

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusTarget
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEvent
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import kotlin.math.max
import kotlinx.coroutines.delay
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuDivider
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.toastsStandHere

/** What leaves the editor. Each starts at once and reports back through a toast. */
class ScreenshotOutput(
    val onCopy: () -> Unit,
    val onShare: () -> Unit,
    val onSave: () -> Unit,
    val onUpload: () -> Unit,
    val fitsJpeg: () -> Boolean = { true },
    val busy: Boolean = false,
)

@Composable
fun ScreenshotEditorScreen(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    onClose: () -> Unit,
    output: ScreenshotOutput,
) {
    var undone by remember { mutableStateOf<Pair<Int, EditName?>?>(null) }
    fun note(text: Int, name: EditName?) {
        if (name != null) undone = text to name
    }
    val undo = { note(R.string.screenshot_undone, model.undo()) }
    val redo = { note(R.string.screenshot_redone, model.redo()) }
    val drawing = model.long && model.tool?.kinds?.isNotEmpty() == true
    LaunchedEffect(drawing) { if (drawing) undone = R.string.screenshot_two_fingers to null }
    BackHandler(enabled = model.editingText != null || model.selected != null) {
        if (model.editingText != null) model.finishText() else model.select(null)
    }
    // Keys go to the picture, never to Close, which is what Android focuses by itself after typing.
    val keys = remember { FocusRequester() }
    val typing = model.editingText != null
    LaunchedEffect(typing) { if (!typing) keys.requestFocus() }
    CapMediaTheme {
        CompositionLocalProvider(LocalContentColor provides Color.White) {
            BoxWithConstraints(
                Modifier.fillMaxSize()
                    .testTag("screenshot-editor")
                    .background(CapTheme.colors.viewer)
                    .windowInsetsPadding(WindowInsets.safeDrawing)
                    .onKeyEvent { model.shortcut(it, undo, redo, output) }
                    .focusRequester(keys)
                    .focusTarget()
            ) {
                val aside = maxWidth > maxHeight && maxWidth >= WIDE
                val side = if (maxWidth >= WIDER) 392.dp else 328.dp
                EditorLayout(side.takeIf { aside }, Modifier.imePadding()) {
                    Header(model, onClose, undo, redo, output)
                    Box(
                        (if (aside) Modifier.toastsStandHere(inside = true) else Modifier).zIndex(
                            1f
                        )
                    ) {
                        ScreenshotStage(model, images)
                        StageNote(undone) { undone = null }
                    }
                    Dock(model, images, aside, roomy = aside && maxHeight >= ROOMY)
                }
            }
        }
    }
}

/**
 * On a screen that lies on its side the controls stand beside the picture, which then has the whole
 * height. The picture keeps its place in the composition, so turning the phone keeps the zoom.
 */
@Composable
private fun EditorLayout(side: Dp?, modifier: Modifier, content: @Composable () -> Unit) {
    Layout(content, modifier) { (header, stage, dock), constraints ->
        val width = constraints.maxWidth
        val height = constraints.maxHeight
        val beside = side?.roundToPx() ?: 0
        val column = if (side == null) width else beside
        fun strip(room: Int) = Constraints(column, column, 0, max(0, room))
        val above = header.measure(strip(height))
        val below = dock.measure(strip(height - above.height))
        val left = height - above.height - below.height
        val picture =
            stage.measure(
                if (side == null) Constraints.fixed(width, max(0, left))
                else Constraints.fixed(width - beside, height)
            )
        layout(width, height) {
            above.place(width - column, 0)
            picture.place(0, if (side == null) above.height else 0)
            below.place(width - column, if (side == null) height - below.height else above.height)
        }
    }
}

private fun ScreenshotEditorModel.shortcut(
    event: KeyEvent,
    undo: () -> Unit,
    redo: () -> Unit,
    output: ScreenshotOutput,
): Boolean {
    if (event.type != KeyEventType.KeyDown || editingText != null) return false
    when {
        event.isCtrlPressed && event.key == Key.Z -> if (event.isShiftPressed) redo() else undo()
        event.isCtrlPressed && event.key == Key.C -> output.onCopy()
        event.isCtrlPressed && event.key == Key.D -> selected?.let(::duplicate)
        event.key == Key.Delete || event.key == Key.Backspace -> deleteSelected()
        else -> return false
    }
    return true
}

@Composable
private fun Header(
    model: ScreenshotEditorModel,
    onClose: () -> Unit,
    undo: () -> Unit,
    redo: () -> Unit,
    output: ScreenshotOutput,
) {
    BoxWithConstraints(Modifier.fillMaxWidth().padding(start = 4.dp, end = 12.dp)) {
        val worded = maxWidth / LocalDensity.current.fontScale >= 372.dp
        Row(
            Modifier.fillMaxWidth().heightIn(min = HEADER_HEIGHT),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CapIconButton(CapIcons.Close, stringResource(R.string.screenshot_close), onClose)
            AnimatedVisibility(
                model.canUndo || model.canRedo,
                enter = fadeIn(CapMotion.fade()),
                exit = fadeOut(CapMotion.fade()),
            ) {
                Row {
                    CapIconButton(
                        CapIcons.Undo,
                        named(R.string.screenshot_undo, model.history.undoName),
                        undo,
                        Modifier.testTag("screenshot-undo"),
                        enabled = model.canUndo,
                    )
                    CapIconButton(
                        CapIcons.Redo,
                        named(R.string.screenshot_redo, model.history.redoName),
                        redo,
                        Modifier.testTag("screenshot-redo"),
                        enabled = model.canRedo,
                    )
                }
            }
            Spacer(Modifier.weight(1f))
            More(model, output)
            if (worded) {
                CapButton(
                    stringResource(R.string.screenshot_copy_short),
                    output.onCopy,
                    Modifier.testTag("screenshot-copy"),
                    style = CapButtonStyle.Plain,
                    size = CapButtonSize.Medium,
                )
                CapButton(
                    stringResource(R.string.screenshot_share),
                    output.onShare,
                    Modifier.testTag("screenshot-share").padding(vertical = 6.dp),
                    size = CapButtonSize.Medium,
                    loading = output.busy,
                )
            } else {
                CapIconButton(
                    CapIcons.Copy,
                    stringResource(R.string.screenshot_copy),
                    output.onCopy,
                    Modifier.testTag("screenshot-copy"),
                )
                CapIconButton(
                    CapIcons.Share,
                    stringResource(R.string.screenshot_share),
                    output.onShare,
                    Modifier.testTag("screenshot-share"),
                    style = CapButtonStyle.Primary,
                )
            }
        }
    }
}

@Composable
private fun named(text: Int, name: EditName?): String {
    name ?: return stringResource(text, "").trim()
    val kind = name.kind?.let { stringResource(it.label).lowercase() }.orEmpty()
    return stringResource(text, stringResource(name.edit.label, kind).trim())
}

@Composable
private fun More(model: ScreenshotEditorModel, output: ScreenshotOutput) {
    var open by remember { mutableStateOf(false) }
    fun close(then: () -> Unit) {
        open = false
        then()
    }
    Box {
        CapIconButton(
            CapIcons.More,
            stringResource(R.string.screenshot_more),
            { open = true },
            Modifier.testTag("screenshot-more"),
        )
        CapMenu(open, { open = false }) {
            CapMenuItem(
                stringResource(R.string.screenshot_upload),
                { close(output.onUpload) },
                icon = CapIcons.Link,
            )
            CapMenuItem(
                stringResource(R.string.screenshot_save),
                { close(output.onSave) },
                icon = CapIcons.Download,
            )
            CapMenuDivider()
            val fitsJpeg = output.fitsJpeg()
            val format = if (fitsJpeg) model.taste.format else ImageFormat.PNG
            CapMenuItem(
                stringResource(R.string.screenshot_format_png),
                { close { model.remember(ImageFormat.PNG) } },
                detail = stringResource(R.string.screenshot_format_png_detail),
                selected = format == ImageFormat.PNG,
            )
            if (fitsJpeg)
                CapMenuItem(
                    stringResource(R.string.screenshot_format_jpeg),
                    { close { model.remember(ImageFormat.JPEG) } },
                    detail = stringResource(R.string.screenshot_format_jpeg_detail),
                    selected = format == ImageFormat.JPEG,
                )
        }
    }
}

@Composable
private fun BoxScope.StageNote(
    undone: Pair<Int, EditName?>?,
    onRead: () -> Unit,
) {
    LaunchedEffect(undone) {
        if (undone != null) {
            delay(NOTE_MILLIS)
            onRead()
        }
    }
    val text = undone?.let { named(it.first, it.second) }
    var last by remember { mutableStateOf("") }
    if (text != null) last = text
    AnimatedVisibility(
        text != null,
        Modifier.align(Alignment.TopCenter).padding(top = 8.dp),
        enter = fadeIn(CapMotion.fade()),
        exit = fadeOut(CapMotion.fade()),
    ) {
        Text(
            last,
            Modifier.background(CapTheme.colors.tray, CircleShape)
                .padding(horizontal = 14.dp, vertical = 8.dp)
                .semantics { liveRegion = LiveRegionMode.Polite },
            color = Color.White,
            style = CapType.secondary,
        )
    }
}

@Composable
private fun Dock(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    aside: Boolean,
    roomy: Boolean,
) {
    Column(
        (if (aside) Modifier else Modifier.toastsStandHere())
            .fillMaxWidth()
            .padding(top = 4.dp, bottom = 4.dp),
        Arrangement.spacedBy(if (aside) 8.dp else 2.dp),
        Alignment.CenterHorizontally,
    ) {
        if (aside) ToolRow(model)
        AnimatedContent(
            model.tool?.takeIf { it.kinds.isEmpty() },
            Modifier.widthIn(max = 640.dp),
            transitionSpec = {
                fadeIn(CapMotion.fade()) togetherWith
                    fadeOut(CapMotion.fade()) using
                    SizeTransform(clip = true) { _, _ -> CapMotion.smooth() }
            },
            contentAlignment = if (aside) Alignment.TopCenter else Alignment.BottomCenter,
            label = "panel",
        ) { tool ->
            when (tool) {
                Tool.CROP -> CropPanel(model)
                Tool.FRAME ->
                    if (roomy) FrameInspector(model, images) else FramePanel(model, images)
                else -> OptionLine(model)
            }
        }
        if (!aside && model.editingText == null) ToolRow(model)
    }
}

/** What is above and below the picture in a phone's hand, at the usual size of text. */
val HEADER_HEIGHT = 60.dp
val DOCK_HEIGHT = 118.5.dp

private val WIDE = 640.dp
private val WIDER = 840.dp
private val ROOMY = 640.dp
private const val NOTE_MILLIS = 1400L
