package so.cap.mobile.features.screenshot

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.min
import kotlin.math.min
import so.cap.kit.AspectRatio
import so.cap.kit.BackgroundSource
import so.cap.kit.DeviceFinish
import so.cap.kit.LookKind
import so.cap.kit.Rgb
import so.cap.kit.ScreenshotLooks
import so.cap.kit.ScreenshotProject
import so.cap.kit.Studio
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.features.studio.SkyClouds
import so.cap.mobile.features.studio.drawBackground
import so.cap.mobile.features.studio.exportTextMeasurer

private enum class FrameSetting(@StringRes val label: Int) {
    LOOKS(R.string.screenshot_frame_looks),
    BACKGROUND(R.string.screenshot_frame_background),
    PADDING(R.string.screenshot_padding),
    CORNERS(R.string.screenshot_rounding),
    SHADOW(R.string.screenshot_shadow),
    SHAPE(R.string.screenshot_frame_shape),
    DEVICE(R.string.screenshot_frame_device),
    STATUS_BAR(R.string.screenshot_frame_status_bar),
}

/**
 * Finished looks first. Each setting behind them takes the same place, so the picture stays put.
 */
@Composable
fun FramePanel(model: ScreenshotEditorModel, images: ScreenshotImages) {
    var setting by rememberSaveable { mutableStateOf(FrameSetting.LOOKS) }
    val framed = model.project.background.source != BackgroundSource.None
    val settings =
        FrameSetting.entries.filter {
            when (it) {
                FrameSetting.SHADOW -> framed
                FrameSetting.STATUS_BAR -> model.canCleanStatusBar
                else -> true
            }
        }
    if (setting !in settings) setting = FrameSetting.LOOKS
    BackHandler(enabled = setting != FrameSetting.LOOKS) { setting = FrameSetting.LOOKS }
    Column(Modifier.fillMaxWidth()) {
        AnimatedContent(
            setting,
            Modifier.fillMaxWidth().heightIn(min = 104.dp),
            transitionSpec = { fadeIn(CapMotion.fade()) togetherWith fadeOut(CapMotion.fade()) },
            contentAlignment = Alignment.Center,
            label = "frame setting",
        ) { shown ->
            Box(Modifier.fillMaxWidth(), Alignment.Center) {
                when (shown) {
                    FrameSetting.LOOKS -> Looks(model, images)
                    FrameSetting.BACKGROUND -> Backgrounds(model, images)
                    FrameSetting.PADDING,
                    FrameSetting.CORNERS,
                    FrameSetting.SHADOW -> Level(model, shown)
                    FrameSetting.SHAPE -> Shapes(model)
                    FrameSetting.DEVICE -> Phone(model)
                    FrameSetting.STATUS_BAR -> StatusBar(model)
                }
            }
        }
        WordChoices(
            settings.map { it to stringResource(it.label) },
            setting,
            {
                model.dropAdjusting()
                setting = it
            },
            Modifier.align(Alignment.CenterHorizontally)
                .testTag("screenshot-settings")
                .padding(horizontal = 12.dp),
            tag = "screenshot-setting",
        )
    }
}

@Composable
private fun Looks(model: ScreenshotEditorModel, images: ScreenshotImages) {
    val haptics = rememberCapHaptics()
    val project = model.project
    val device = project.background.device
    val looks =
        remember(project.visible, images, device.finish, device.punchHole) {
            ScreenshotLooks.all(project.visibleTrack, images.map.palette, device)
        }
    val track = CapTheme.colors.onCanvasSecondary.copy(alpha = UNCHOSEN)
    BoxWithConstraints(Modifier.fillMaxWidth(), Alignment.Center) {
        val least = 54.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)
        val slot = ((maxWidth - 16.dp) / looks.size).coerceAtMost(72.dp).coerceAtLeast(least)
        Row(Modifier.sideways().selectableGroup().padding(horizontal = 8.dp)) {
            for (look in looks) {
                val background =
                    look.background.copy(
                        device = look.background.device.copy(cleanStatusBar = device.cleanStatusBar)
                    )
                val chosen = project.background == background
                Column(
                    Modifier.inView(chosen)
                        .width(slot)
                        .selectable(
                            chosen,
                            remember { MutableInteractionSource() },
                            null,
                            role = Role.RadioButton,
                        ) {
                            if (!chosen) haptics.tick()
                            model.use(look)
                        }
                        .testTag("screenshot-look-${look.kind.name.lowercase()}")
                        .padding(vertical = 4.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    LookPicture(
                        ScreenshotLooks.sample(project, background),
                        images,
                        chosen,
                        Modifier.width(min(slot - 6.dp, 54.dp)).aspectRatio(3f / 4),
                    )
                    Text(
                        stringResource(look.kind.label),
                        color = if (chosen) Color.White else track,
                        style = CapType.label,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

private val LookKind.label: Int
    get() =
        when (this) {
            LookKind.PLAIN -> R.string.screenshot_look_plain
            LookKind.MATCH -> R.string.screenshot_look_match
            LookKind.PAPER -> R.string.background_paper
            LookKind.INK -> R.string.background_ink
            LookKind.SKY -> R.string.background_sky
            LookKind.PHONE -> R.string.frame_phone
        }

// The whole shot in its frame, small. The marks would only be specks here.
@Composable
private fun LookPicture(
    project: ScreenshotProject,
    images: ScreenshotImages,
    chosen: Boolean,
    modifier: Modifier,
) {
    val context = LocalContext.current
    val ring by animateFloatAsState(if (chosen) 1f else 0f, CapMotion.snappy(), label = "look")
    val edge = CapTheme.colors.hairline
    val scene =
        remember(project, images) {
            ScreenshotScene(
                project,
                images,
                project.wallpaper(context),
                exportTextMeasurer(context),
                picture = { _, _ -> listOf(images.small) },
            )
        }
    Canvas(modifier) {
        val room = 4.dp.toPx() * ring
        val tile = Rect(Offset.Zero, size).deflate(room)
        val fit = min(tile.width / scene.size.width, tile.height / scene.size.height)
        val shown =
            Rect(
                tile.center - Offset(scene.size.width, scene.size.height) * (fit / 2),
                scene.size * fit,
            )
        val corner = CornerRadius(min(10.dp.toPx() - room, shown.minDimension / 4))
        val outline = Path().apply { addRoundRect(RoundRect(shown, corner)) }
        clipPath(outline) {
            drawIntoCanvas { canvas ->
                canvas.save()
                canvas.translate(shown.left, shown.top)
                canvas.scale(fit, fit)
                canvas.drawScreenshot(scene.size) {
                    with(scene) { drawAll(Rect(Offset.Zero, scene.size)) }
                }
                canvas.restore()
            }
        }
        drawPath(outline, edge, style = Stroke(1.dp.toPx()))
        if (ring > 0f)
            drawRoundRect(
                Color.White.copy(alpha = ring),
                Offset(1.dp.toPx(), 1.dp.toPx()),
                Size(size.width - 2.dp.toPx(), size.height - 2.dp.toPx()),
                CornerRadius(12.dp.toPx()),
                Stroke(2.dp.toPx()),
            )
    }
}

@Composable
private fun Backgrounds(model: ScreenshotEditorModel, images: ScreenshotImages) {
    val current = model.project.background
    val suggested = remember(images) { ScreenshotLooks.suggested(images.map.palette) }
    val sources =
        remember(suggested) {
            listOf(BackgroundSource.None) +
                suggested +
                Studio.WALLPAPER_PRESETS +
                listOf(
                    BackgroundSource.Color(Rgb(0xFF, 0xFF, 0xFF)),
                    BackgroundSource.Color(Rgb(0x11, 0x11, 0x11)),
                )
        }
    Row(
        Modifier.sideways().selectableGroup().padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        sources.forEachIndexed { index, source ->
            Swatch(
                source,
                stringResource(R.string.screenshot_background_number, index + 1, sources.size),
                source == current.source,
                {
                    val size = model.project.visibleTrack
                    val spare =
                        if (source == BackgroundSource.None || current.padding > 0.0) current
                        else ScreenshotLooks.balanced(source, size, current.device)
                    model.change(
                        model.project.copy(
                            background =
                                spare.copy(
                                    source = source,
                                    shadow =
                                        if (source == BackgroundSource.None) 0.0 else spare.shadow,
                                )
                        )
                    )
                },
            )
        }
    }
}

@Composable
private fun Swatch(
    source: BackgroundSource,
    label: String,
    chosen: Boolean,
    onClick: () -> Unit,
) {
    val haptics = rememberCapHaptics()
    val ring by animateFloatAsState(if (chosen) 1f else 0f, CapMotion.snappy(), label = "swatch")
    val faint = CapTheme.colors.onCanvasSecondary
    Canvas(
        Modifier.size(48.dp)
            .selectable(
                chosen,
                remember { MutableInteractionSource() },
                null,
                role = Role.RadioButton,
            ) {
                if (!chosen) haptics.tick()
                onClick()
            }
            .semantics { contentDescription = label }
    ) {
        val radius = 16.dp.toPx()
        val circle =
            Path().apply {
                addOval(Rect(center - Offset(radius, radius), Size(radius * 2, radius * 2)))
            }
        if (source == BackgroundSource.None) {
            drawCircle(faint, radius, style = Stroke(1.5.dp.toPx()))
            val arm = radius * 0.7f
            drawLine(
                faint,
                center + Offset(-arm, arm),
                center + Offset(arm, -arm),
                1.5.dp.toPx(),
            )
        } else {
            clipPath(circle) { drawBackground(source, null, SkyClouds.NONE) }
            drawCircle(Color.White.copy(alpha = 0.2f), radius, style = Stroke(1.dp.toPx()))
        }
        if (ring > 0f)
            drawCircle(
                Color.White.copy(alpha = ring),
                19.5.dp.toPx(),
                style = Stroke(2.dp.toPx()),
            )
    }
}

@Composable
private fun Level(model: ScreenshotEditorModel, setting: FrameSetting) {
    val background = model.project.background
    val value =
        when (setting) {
            FrameSetting.PADDING -> background.padding
            FrameSetting.CORNERS -> background.rounding / MOST_ROUNDING * 100
            else -> background.shadow
        }
    LevelTrack(
        value / 100,
        { place ->
            val next = place * 100
            model.adjust(
                model.project.copy(
                    background =
                        when (setting) {
                            FrameSetting.PADDING -> background.copy(padding = next)
                            FrameSetting.CORNERS ->
                                background.copy(rounding = next * MOST_ROUNDING / 100)
                            else -> background.copy(shadow = next)
                        }
                )
            )
        },
        model::finishAdjusting,
        stringResource(setting.label),
        Modifier.fillMaxWidth().padding(horizontal = 24.dp),
    )
}

@Composable
private fun Shapes(model: ScreenshotEditorModel) {
    WordChoices(
        listOf(
            AspectRatio.AUTO to stringResource(R.string.screenshot_shape_fit),
            AspectRatio.SQUARE to stringResource(R.string.aspect_square),
            AspectRatio.TALL to "3:4",
            AspectRatio.VERTICAL to "9:16",
            AspectRatio.CLASSIC to "4:3",
            AspectRatio.WIDE to "16:9",
        ),
        model.project.aspectRatio,
        { model.change(model.project.copy(aspectRatio = it)) },
        Modifier.padding(horizontal = 12.dp),
        tag = "screenshot-shape",
    )
}

@Composable
private fun Phone(model: ScreenshotEditorModel) {
    val device = model.project.background.device
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        WordChoices(
            listOf(
                null to stringResource(R.string.frame_none),
                DeviceFinish.DARK to stringResource(R.string.device_finish_dark),
                DeviceFinish.LIGHT to stringResource(R.string.device_finish_light),
            ),
            device.finish.takeIf { device.frame },
            {
                model.changeDevice(device.copy(frame = it != null, finish = it ?: device.finish))
            },
            tag = "screenshot-frame",
        )
        if (device.frame && model.project.visible.y == 0.0) {
            val label = stringResource(R.string.device_punch_hole)
            WordChoices(
                listOf(
                    true to label,
                    false to stringResource(R.string.screenshot_no_camera_hole),
                ),
                device.punchHole,
                { model.changeDevice(device.copy(punchHole = it)) },
                tag = "screenshot-hole",
            )
        }
    }
}

// Some captures hold only the app, and nothing in the picture says so for certain. There the new
// bar is shown on the picture first and kept only on request.
@Composable
private fun StatusBar(model: ScreenshotEditorModel) {
    val device = model.project.background.device
    val uncertain = model.project.insets?.statusBarMayBeAbsent == true
    var asking by remember { mutableStateOf(false) }
    if (asking) {
        BackHandler {
            asking = false
            model.dropAdjusting()
        }
        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Text(
                stringResource(R.string.screenshot_status_bar_check),
                Modifier.padding(horizontal = 20.dp),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                DockAction(
                    stringResource(R.string.action_cancel),
                    {
                        asking = false
                        model.dropAdjusting()
                    },
                )
                DockAction(
                    stringResource(R.string.screenshot_status_bar_keep),
                    {
                        asking = false
                        model.finishAdjusting()
                    },
                    Modifier.testTag("apply-status-bar"),
                )
            }
        }
        return
    }
    WordChoices(
        listOf(
            false to stringResource(R.string.screenshot_status_bar_original),
            true to stringResource(R.string.screenshot_status_bar_clean),
        ),
        device.cleanStatusBar,
        { clean ->
            val next = device.copy(cleanStatusBar = clean)
            if (clean && uncertain && !device.cleanStatusBar) {
                asking = true
                model.adjust(
                    model.project.copy(background = model.project.background.copy(device = next))
                )
            } else model.changeDevice(next)
        },
        tag = "screenshot-status-bar",
    )
}

private const val MOST_ROUNDING = 30.0
