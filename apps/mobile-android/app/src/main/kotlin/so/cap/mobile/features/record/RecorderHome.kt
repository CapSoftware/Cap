package so.cap.mobile.features.record

import androidx.annotation.DrawableRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.cos
import kotlin.math.pow
import kotlin.math.sin
import so.cap.kit.CapSummary
import so.cap.mobile.R
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapEasing
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capFloatingShadow
import so.cap.mobile.designsystem.initials

private val DialBottomSpace = 143.dp
private val DialFaceRadius = 252.dp
private val DialLabelRadius = 214.dp
private val CrownRadius = 288.dp
private val NoticeMinimumHeight = 72.dp
private val DialAccessoryHeight = 48.dp
private val LabelHeight = 46.dp
private val AccountTop = 34.dp

enum class RecorderVisualPhase {
    Idle,
    Countdown,
    Live,
    Paused,
    Saved,
}

data class RecorderDialMode(
    val id: String,
    val title: String,
    val label: String,
    val enabled: Boolean = true,
)

data class RecorderNoticeAction(val label: String, val onClick: () -> Unit)

data class RecorderNotice(
    val title: String,
    val message: String,
    val primary: RecorderNoticeAction? = null,
    val secondary: RecorderNoticeAction? = null,
)

@Composable
fun RecorderHome(
    modes: List<RecorderDialMode>,
    mode: String,
    onMode: (String) -> Unit,
    phase: RecorderVisualPhase,
    readout: String,
    caption: String,
    clock: String,
    microphoneOn: Boolean,
    cameraOn: Boolean,
    cameraVisible: Boolean,
    cameraInteractive: Boolean,
    readoutWarning: Boolean,
    accessoryVisible: Boolean,
    shutterEnabled: Boolean,
    screenshot: Boolean,
    saved: Boolean,
    latestCap: CapSummary?,
    onShutter: () -> Unit,
    onPause: () -> Unit,
    onMicrophone: () -> Unit,
    onCamera: () -> Unit,
    onLibrary: () -> Unit,
    onSettings: () -> Unit,
    accountName: String,
    accountImageUrl: String?,
    modifier: Modifier = Modifier,
    notice: RecorderNotice? = null,
    preparing: Boolean = false,
    cameraPreview: (@Composable (Modifier) -> Unit)? = null,
    dialAccessory: (@Composable () -> Unit)? = null,
    accessory: (@Composable () -> Unit)? = null,
) {
    val open = phase == RecorderVisualPhase.Idle || phase == RecorderVisualPhase.Saved
    val colors = CapTheme.colors
    val fontScale = LocalDensity.current.fontScale
    val dialLabels = recorderDialLabelLayout(modes, fontScale)
    val dialLabelStep = dialLabels.angleStep
    val selected = modes.indexOfFirst { it.id == mode }.coerceAtLeast(0)
    val dialRotation by
        animateFloatAsState(
            targetValue = (1 - selected) * dialLabelStep,
            animationSpec = tween(CapMotion.PANEL_MILLIS, easing = CapEasing.springLike),
            label = "recorder-dial-rotation",
        )
    val dialScale by
        animateFloatAsState(
            targetValue = if (open) 1f else 0.3f,
            animationSpec = tween(CapMotion.PANEL_MILLIS, easing = CapEasing.emphasized),
            label = "recorder-dial-scale",
        )
    val dialAlpha by
        animateFloatAsState(
            targetValue = if (open) 1f else 0f,
            animationSpec = tween(if (open) 200 else 150, easing = CapEasing.linear),
            label = "recorder-dial-alpha",
        )
    val dialAccessibilityScale = recorderDialAccessibilityScale(fontScale)
    BoxWithConstraints(
        modifier.fillMaxSize().background(colors.background).pointerInput(modes, selected, open) {
            var total = 0f
            detectHorizontalDragGestures(
                onDragStart = { total = 0f },
                onDragEnd = {
                    if (open && kotlin.math.abs(total) >= 36f) {
                        val next =
                            (selected + if (total < 0) 1 else -1).coerceIn(
                                0,
                                modes.lastIndex,
                            )
                        if (next != selected && modes.getOrNull(next)?.enabled == true) {
                            onMode(modes[next].id)
                        }
                    }
                    total = 0f
                },
                onHorizontalDrag = { _, amount -> total += amount },
            )
        }
    ) {
        val width = maxWidth
        val height = maxHeight
        val centerX = width / 2
        val centerY = height - DialBottomSpace
        val visualDialScale = dialScale * dialAccessibilityScale
        Box(
            Modifier.fillMaxSize().graphicsLayer {
                scaleX = visualDialScale
                scaleY = visualDialScale
                translationX = (1f - visualDialScale) * (centerX.toPx() - size.width / 2f)
                translationY = (1f - visualDialScale) * (centerY.toPx() - size.height / 2f)
                alpha = dialAlpha
            }
        ) {
            DialRings(dialRotation, dialLabelStep, centerX, centerY)
            Crown(microphoneOn, centerX, centerY)
            Box(
                Modifier.offset(x = centerX, y = centerY - (CrownRadius + 30.dp))
                    .size(1.dp)
                    .testTag("recorder-dial-clearance")
            )
            repeat(5) { index ->
                val point = recorderCrownMaximumEnd(centerX, centerY, index)
                Box(
                    Modifier.offset(x = point.first, y = point.second)
                        .size(1.dp)
                        .testTag("recorder-crown-probe-$index")
                )
            }
        }
        val statusBarTop = WindowInsets.statusBars.asPaddingValues().calculateTopPadding()
        val topShift = (statusBarTop - AccountTop).coerceAtLeast(0.dp)
        val upperMinTop = topShift + if (accessory != null && accessoryVisible) 146.dp else 92.dp
        val cameraMakesRoom =
            notice != null && centerY - 358.dp - 12.dp - upperMinTop < NoticeMinimumHeight
        val cameraAffordanceVisible =
            cameraVisible && (cameraOn || notice == null) && !cameraMakesRoom
        val cameraObstructionTop = if (cameraAffordanceVisible) centerY - 358.dp else centerY
        val crownObstructionTop = centerY - (CrownRadius + 30.dp) * dialAccessibilityScale
        val upperMaxBottom = minOf(cameraObstructionTop, crownObstructionTop) - 12.dp
        val labelObstructionTop = centerY - DialLabelRadius * visualDialScale - LabelHeight / 2
        val noticeAboveLabels = minOf(cameraObstructionTop, labelObstructionTop) - 12.dp
        val labelsMakeRoom = notice != null && noticeAboveLabels - upperMinTop < NoticeMinimumHeight
        val shutterObstructionTop =
            if (dialAccessory != null && accessoryVisible) {
                centerY - 76.dp * dialAccessibilityScale - DialAccessoryHeight
            } else {
                centerY - 48.dp
            }
        val noticeMaxBottom =
            if (labelsMakeRoom) {
                minOf(cameraObstructionTop, shutterObstructionTop) - 12.dp
            } else {
                noticeAboveLabels
            }
        if (!labelsMakeRoom) {
            Box(Modifier.fillMaxSize().alpha(dialAlpha)) {
                DialLabels(
                    modes,
                    selected,
                    dialRotation,
                    centerX,
                    centerY,
                    visualDialScale,
                    dialLabelStep,
                    dialLabels,
                    open,
                    onMode,
                )
            }
        }

        val upperPreferredTop = if (height < 700.dp) height * 0.18f else 196.dp
        UpperContent(
            minimumTop = upperMinTop,
            preferredTop = upperPreferredTop,
            maxBottom = if (notice != null) noticeMaxBottom else upperMaxBottom,
        ) {
            when {
                notice != null ->
                    RecorderNoticeContent(
                        notice,
                        width = upperContentWidth(width, fontScale, 328.dp),
                        maxHeight = (noticeMaxBottom - upperMinTop).coerceAtLeast(0.dp),
                        modes =
                            if (labelsMakeRoom) {
                                { width -> NoticeModeTabs(modes, selected, open, width, onMode) }
                            } else {
                                null
                            },
                    )
                preparing -> CircularProgressIndicator(color = colors.text)
                else ->
                    TimerReadout(
                        phase = phase,
                        readout = readout,
                        caption = caption,
                        warning = readoutWarning,
                        captionWidth = upperContentWidth(width, fontScale, 280.dp),
                        readoutWidth = width,
                    )
            }
        }

        AccountButton(
            name = accountName,
            imageUrl = accountImageUrl,
            enabled = open,
            onClick = onSettings,
            modifier =
                Modifier.align(Alignment.TopEnd)
                    .padding(end = 14.dp, top = AccountTop + topShift)
                    .alpha(dialAlpha),
        )

        val cameraTop = centerY - 358.dp
        val cameraStart = centerX - 174.dp
        val cameraScale by
            animateFloatAsState(
                targetValue = if (cameraOn && cameraAffordanceVisible) 1f else 0f,
                animationSpec = tween(CapMotion.PANEL_MILLIS, easing = CapEasing.springLike),
                label = "recorder-camera-scale",
            )
        if (cameraOn && cameraAffordanceVisible) {
            Box(
                Modifier.offset(x = cameraStart, y = cameraTop)
                    .size(88.dp)
                    .testTag("recorder-camera")
                    .graphicsLayer {
                        scaleX = cameraScale
                        scaleY = cameraScale
                        alpha = cameraScale
                    }
                    .clip(CircleShape)
                    .then(
                        if (cameraInteractive) {
                            Modifier.clickable(
                                role = Role.Button,
                                onClickLabel = stringResource(R.string.recorder_camera_preview_off),
                                onClick = onCamera,
                            )
                        } else {
                            Modifier
                        }
                    )
                    .semantics {
                        contentDescription =
                            if (cameraInteractive) "Camera preview. Tap to turn the camera off"
                            else "Camera preview"
                    },
                contentAlignment = Alignment.Center,
            ) {
                CameraStarting()
                cameraPreview?.invoke(Modifier.fillMaxSize())
            }
        } else if (cameraAffordanceVisible && open) {
            Box(
                Modifier.offset(x = cameraStart + 22.dp, y = cameraTop + 22.dp)
                    .size(44.dp)
                    .testTag("recorder-camera")
                    .clip(CircleShape)
                    .border(1.dp, colors.dialRim, CircleShape)
                    .clickable(
                        role = Role.Button,
                        onClickLabel = stringResource(R.string.recorder_camera_preview_on),
                        onClick = onCamera,
                    )
                    .semantics {
                        contentDescription = "Camera is off. Tap to turn it on"
                    },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    painterResource(R.drawable.ic_cap_camera_off),
                    contentDescription = null,
                    modifier = Modifier.size(22.dp),
                    tint = colors.textSecondary,
                )
            }
        }

        val accessoriesTop = centerY - 26.dp
        RecorderLibraryTile(
            latest = latestCap,
            saved = saved,
            enabled = open,
            onClick = onLibrary,
            modifier = Modifier.offset(x = centerX - 144.dp, y = accessoriesTop).alpha(dialAlpha),
        )
        MicrophoneButton(
            on = microphoneOn,
            color = if (microphoneOn) colors.text else colors.textSecondary,
            onClick = onMicrophone,
            modifier = Modifier.offset(x = centerX + 92.dp, y = accessoriesTop).alpha(dialAlpha),
        )
        if (accessory != null && accessoryVisible) {
            Box(
                Modifier.align(Alignment.TopCenter)
                    .padding(top = topShift + 92.dp)
                    .alpha(if (open) dialAlpha else 1f)
            ) {
                accessory()
            }
        }
        if (dialAccessory != null && accessoryVisible) {
            AccessoryContent(bottom = centerY - 76.dp * dialAccessibilityScale) {
                dialAccessory()
            }
        }

        RecorderShutter(
            phase = phase,
            clock = clock,
            microphoneOn = microphoneOn,
            enabled = shutterEnabled,
            screenshot = screenshot,
            onShutter = onShutter,
            onPause = onPause,
            onMicrophone = onMicrophone,
            modifier = Modifier.offset(x = centerX - 122.dp, y = centerY - 48.dp),
        )
    }
}

@Composable
private fun AccessoryContent(bottom: Dp, content: @Composable () -> Unit) {
    Layout(content = content, modifier = Modifier.fillMaxSize()) { measurables, constraints ->
        val placeable = measurables.single().measure(constraints.copy(minWidth = 0, minHeight = 0))
        val x = ((constraints.maxWidth - placeable.width) / 2).coerceAtLeast(0)
        val y = bottom.roundToPx() - placeable.height
        layout(constraints.maxWidth, constraints.maxHeight) { placeable.place(x, y) }
    }
}

@Composable
fun RecorderCameraFlipButton(
    visible: Boolean,
    facingBack: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    if (!visible) return
    val turn by
        animateFloatAsState(
            targetValue = if (facingBack) 180f else 0f,
            animationSpec = spring(stiffness = 300f),
            label = "recorder-camera-flip-turn",
        )
    val label =
        stringResource(
            if (facingBack) R.string.recorder_flip_to_front else R.string.recorder_flip_to_back
        )
    Box(
        modifier
            .size(48.dp)
            .testTag("recorder-camera-flip")
            .clip(CircleShape)
            .background(CapTheme.colors.quietFill)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics { contentDescription = label }
            .alpha(if (enabled) 1f else 0.5f),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(R.drawable.ic_cameraswitch),
            contentDescription = null,
            modifier = Modifier.size(20.dp).graphicsLayer { rotationY = turn },
            tint = CapTheme.colors.text,
        )
    }
}

private data class RecorderDialLabelLayout(
    val angleStep: Float,
    val widths: List<Dp>,
    val style: TextStyle,
    val horizontalPadding: Dp,
)

@Composable
private fun recorderDialLabelLayout(
    modes: List<RecorderDialMode>,
    fontScale: Float,
): RecorderDialLabelLayout {
    val density = LocalDensity.current
    val measurer = rememberTextMeasurer()
    val style = CapType.bodyStrong.capFontScale(fontScale, 1.15f)
    val horizontalPadding = if (fontScale > 1.15f) 6.dp else 10.dp
    val widths = modes.map { item ->
        val textWidth = with(density) { measurer.measure(item.label, style).size.width.toDp() }
        (textWidth + horizontalPadding * 2).coerceAtLeast(44.dp)
    }
    val radius = DialLabelRadius * recorderDialAccessibilityScale(fontScale)
    val largestHalfPair =
        widths.zipWithNext().maxOfOrNull { (left, right) ->
            (left.value + right.value) / 2f + 12f
        } ?: 0f
    val angleStep =
        maxOf(26f, Math.toDegrees((largestHalfPair / radius.value).toDouble()).toFloat())
    return RecorderDialLabelLayout(angleStep, widths, style, horizontalPadding)
}

private fun recorderDialAccessibilityScale(fontScale: Float) =
    if (fontScale <= 1.15f) {
        1f
    } else {
        (1f - (fontScale - 1.15f) * 0.25f).coerceAtLeast(0.76f)
    }

private fun upperContentWidth(width: Dp, fontScale: Float, baseWidth: Dp): Dp {
    val pageWidth = (width - 48.dp).coerceAtLeast(240.dp)
    return if (fontScale > 1.3f) pageWidth else minOf(baseWidth, pageWidth)
}

@Composable
private fun UpperContent(
    minimumTop: Dp,
    preferredTop: Dp,
    maxBottom: Dp,
    content: @Composable () -> Unit,
) {
    Layout(content = content, modifier = Modifier.fillMaxSize()) { measurables, constraints ->
        val placeable = measurables.single().measure(constraints.copy(minWidth = 0, minHeight = 0))
        val x = ((constraints.maxWidth - placeable.width) / 2).coerceAtLeast(0)
        val lowestTop = maxBottom.roundToPx() - placeable.height
        val y = minOf(preferredTop.roundToPx(), lowestTop).coerceAtLeast(minimumTop.roundToPx())
        layout(constraints.maxWidth, constraints.maxHeight) { placeable.place(x, y) }
    }
}

private fun TextStyle.capFontScale(fontScale: Float, maximumScale: Float): TextStyle {
    if (fontScale <= maximumScale) return this
    val multiplier = maximumScale / fontScale
    return copy(fontSize = fontSize * multiplier, lineHeight = lineHeight * multiplier)
}

@Composable
private fun TimerReadout(
    phase: RecorderVisualPhase,
    readout: String,
    caption: String,
    warning: Boolean,
    captionWidth: Dp,
    readoutWidth: Dp,
) {
    val colors = CapTheme.colors
    val counting = phase == RecorderVisualPhase.Countdown
    val countScale by
        animateFloatAsState(
            targetValue = if (counting) 2.2f else 1f,
            animationSpec = tween(CapMotion.PANEL_MILLIS, easing = CapEasing.emphasized),
            label = "recorder-count-scale",
        )
    val size =
        when {
            readout.length > 5 -> 54
            readout.length > 4 -> 124
            else -> 152
        }
    val numericSize = recorderNumericSize(size)
    val numericStyle =
        fittedTextStyle(
            text = readout,
            style =
                CapType.hugeNumeric.copy(
                    fontSize = numericSize,
                    lineHeight = numericSize * 1.2f,
                ),
            width = readoutWidth,
            widthFraction = 0.96f,
        )
    Column(
        modifier = Modifier.fillMaxWidth().testTag("recorder-timer-caption"),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(
            readout,
            modifier =
                Modifier.fillMaxWidth().graphicsLayer {
                    scaleX = countScale
                    scaleY = countScale
                },
            style = numericStyle,
            color = if (warning) colors.warning else colors.text,
            maxLines = 1,
            softWrap = false,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(if (counting) 60.dp else 4.dp))
        Text(
            caption,
            modifier = Modifier.width(captionWidth),
            style = CapType.body,
            color = colors.textSecondary,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun RecorderNoticeContent(
    notice: RecorderNotice,
    width: Dp,
    maxHeight: Dp,
    modes: (@Composable (Dp) -> Unit)?,
) {
    val colors = CapTheme.colors
    val fontScale = LocalDensity.current.fontScale
    Column(
        modifier =
            Modifier.width(width)
                .heightIn(max = maxHeight)
                .testTag("recorder-permission")
                .verticalScroll(rememberScrollState()),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        modes?.invoke(width)
        Text(
            notice.title,
            style = CapType.detailTitle.capFontScale(fontScale, 1.5f),
            color = colors.text,
            textAlign = TextAlign.Center,
        )
        Text(
            notice.message,
            style =
                CapType.rowTitle
                    .copy(fontWeight = FontWeight.Normal, lineHeight = 24.sp)
                    .capFontScale(fontScale, 1.5f),
            color = colors.textSecondary,
            textAlign = TextAlign.Center,
        )
        if (notice.primary != null) {
            CapPrimaryButton(
                text = notice.primary.label,
                onClick = notice.primary.onClick,
                modifier = Modifier.fillMaxWidth().padding(top = 10.dp),
            )
        }
        if (notice.secondary != null) {
            TextButton(
                onClick = notice.secondary.onClick,
                modifier = Modifier.fillMaxWidth().defaultMinSize(minHeight = 48.dp),
            ) {
                Text(
                    notice.secondary.label,
                    style = CapType.rowTitle,
                    color = colors.text,
                    textAlign = TextAlign.Center,
                )
            }
        }
    }
}

@Composable
private fun NoticeModeTabs(
    modes: List<RecorderDialMode>,
    selected: Int,
    open: Boolean,
    width: Dp,
    onMode: (String) -> Unit,
) {
    val colors = CapTheme.colors
    val fontScale = LocalDensity.current.fontScale
    val tabWidth = width / modes.size
    Row(Modifier.width(width).testTag("recorder-notice-modes")) {
        modes.forEachIndexed { index, item ->
            val chosen = index == selected
            Box(
                Modifier.width(tabWidth)
                    .defaultMinSize(minHeight = 48.dp)
                    .clickable(enabled = open && item.enabled, role = Role.Tab) {
                        onMode(item.id)
                    }
                    .semantics(mergeDescendants = true) {
                        contentDescription = item.title
                        this.selected = chosen
                        if (!item.enabled) stateDescription = "Coming soon"
                    },
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    item.label,
                    style =
                        fittedTextStyle(
                            item.label,
                            CapType.rowTitle.capFontScale(fontScale, 1.5f),
                            tabWidth - 8.dp,
                        ),
                    fontWeight = if (chosen) FontWeight.SemiBold else FontWeight.Medium,
                    color = if (chosen) colors.text else colors.textSecondary,
                    maxLines = 1,
                    softWrap = false,
                    textAlign = TextAlign.Center,
                )
            }
        }
    }
}

@Composable
private fun fittedTextStyle(
    text: String,
    style: TextStyle,
    width: Dp,
    widthFraction: Float = 1f,
): TextStyle {
    val measurer = rememberTextMeasurer()
    val density = LocalDensity.current
    val measured = measurer.measure(text, style, maxLines = 1, softWrap = false)
    val available = with(density) { width.toPx() } * widthFraction
    if (measured.size.width <= available) return style
    val scale = available / measured.size.width
    return style.copy(fontSize = style.fontSize * scale, lineHeight = style.lineHeight * scale)
}

@Composable
private fun recorderNumericSize(size: Int) = with(LocalDensity.current) { size.dp.toSp() }

@Composable
private fun DialRings(rotation: Float, markStep: Float, centerX: Dp, centerY: Dp) {
    val colors = CapTheme.colors
    Canvas(Modifier.fillMaxSize()) {
        val center = Offset(centerX.toPx(), centerY.toPx())
        drawCircle(
            colors.dialRing2,
            radius = 702.dp.toPx(),
            center = center,
            style = androidx.compose.ui.graphics.drawscope.Stroke(1.dp.toPx()),
        )
        drawCircle(
            colors.dialRing2,
            radius = 522.dp.toPx(),
            center = center,
            style = androidx.compose.ui.graphics.drawscope.Stroke(1.dp.toPx()),
        )
        drawCircle(
            colors.dialRing1,
            radius = 342.dp.toPx(),
            center = center,
            style = androidx.compose.ui.graphics.drawscope.Stroke(1.dp.toPx()),
        )
        drawCircle(colors.dialFace, radius = DialFaceRadius.toPx(), center = center)
        drawCircle(
            colors.dialRim,
            radius = DialFaceRadius.toPx(),
            center = center,
            style = androidx.compose.ui.graphics.drawscope.Stroke(1.dp.toPx()),
        )
        val inner = 239.dp.toPx()
        val outer = 247.dp.toPx()
        var degrees = 0f
        while (degrees < 360f) {
            val angle = Math.toRadians((degrees - 90f).toDouble())
            val direction = Offset(cos(angle).toFloat(), sin(angle).toFloat())
            drawLine(
                colors.dialKnurl,
                center + direction * inner,
                center + direction * outer,
                strokeWidth = 1.dp.toPx(),
            )
            degrees += 2f
        }
        for (mark in listOf(-markStep, 0f, markStep)) {
            val angle = Math.toRadians((mark + rotation - 90f).toDouble())
            val direction = Offset(cos(angle).toFloat(), sin(angle).toFloat())
            drawLine(
                colors.textSecondary,
                center + direction * 232.dp.toPx(),
                center + direction * 248.dp.toPx(),
                strokeWidth = 1.5.dp.toPx(),
            )
        }
    }
}

private fun recorderCrownMaximumEnd(centerX: Dp, centerY: Dp, index: Int): Pair<Dp, Dp> {
    val arc = (index - 12) * 2f
    val angle = Math.toRadians((arc - 90f).toDouble())
    val envelope = cos(Math.PI * arc / 52.0).pow(2).toFloat().coerceAtLeast(0.07f)
    val radius = CrownRadius - 30.dp + 30.dp * envelope
    return centerX + (cos(angle).toFloat() * radius.value).dp to
        centerY + (sin(angle).toFloat() * radius.value).dp
}

@Composable
private fun Crown(microphoneOn: Boolean, centerX: Dp, centerY: Dp) {
    val colors = CapTheme.colors
    val transition = rememberInfiniteTransition(label = "recorder-crown")
    val beat by
        transition.animateFloat(
            initialValue = 0f,
            targetValue = (Math.PI * 2).toFloat(),
            animationSpec = infiniteRepeatable(tween(2400, easing = CapEasing.linear)),
            label = "recorder-crown-beat",
        )
    Canvas(Modifier.fillMaxSize()) {
        val center = Offset(centerX.toPx(), centerY.toPx())
        for (index in 0 until 25) {
            val arc = (index - 12) * 2f
            val angle = Math.toRadians((arc - 90f).toDouble())
            val direction = Offset(cos(angle).toFloat(), sin(angle).toFloat())
            val envelope = cos(Math.PI * arc / 52.0).pow(2).toFloat()
            val wave =
                if (microphoneOn) {
                    0.35f +
                        0.65f *
                            kotlin.math.abs(
                                sin(beat + index * 1.7f) * cos(beat * 0.37f + index * 0.6f)
                            )
                } else 0f
            val scale = if (microphoneOn) (envelope * wave).coerceAtLeast(0.07f) else 0.07f
            val height = 30.dp.toPx() * scale
            val foot = center + direction * (CrownRadius - 30.dp).toPx()
            drawLine(
                color = if (microphoneOn) colors.blue else colors.mutedControl,
                start = foot,
                end = foot + direction * height,
                strokeWidth = 2.dp.toPx(),
                cap = androidx.compose.ui.graphics.StrokeCap.Round,
            )
        }
    }
}

@Composable
private fun DialLabels(
    modes: List<RecorderDialMode>,
    selected: Int,
    rotation: Float,
    centerX: Dp,
    centerY: Dp,
    radiusScale: Float,
    angleStep: Float,
    labels: RecorderDialLabelLayout,
    open: Boolean,
    onMode: (String) -> Unit,
) {
    val colors = CapTheme.colors
    val fontScale = LocalDensity.current.fontScale
    val labelRadius = DialLabelRadius * radiusScale
    modes.forEachIndexed { index, item ->
        val angle = (index - 1) * angleStep + rotation
        val radians = Math.toRadians(angle.toDouble())
        val labelWidth = labels.widths[index]
        val x = centerX + (sin(radians) * labelRadius.value).dp - labelWidth / 2
        val y = centerY - (cos(radians) * labelRadius.value).dp - LabelHeight / 2
        val chosen = index == selected
        Text(
            item.label,
            modifier =
                Modifier.offset(x = x, y = y)
                    .width(labelWidth)
                    .height(LabelHeight)
                    .testTag("recorder-dial-label-${item.id}")
                    .rotate(angle)
                    .clickable(enabled = open && item.enabled, role = Role.Tab) {
                        onMode(item.id)
                    }
                    .semantics(mergeDescendants = true) {
                        contentDescription = item.title
                        this.selected = chosen
                        if (!item.enabled) stateDescription = "Coming soon"
                    }
                    .padding(
                        horizontal = labels.horizontalPadding,
                        vertical = if (fontScale > 1.15f) 9.dp else 14.dp,
                    ),
            style = labels.style,
            fontWeight = if (chosen) FontWeight.SemiBold else FontWeight.Medium,
            color = if (chosen) colors.text else colors.textSecondary,
            maxLines = 1,
            softWrap = false,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun AccountButton(
    name: String,
    imageUrl: String?,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier,
) {
    val colors = CapTheme.colors
    Box(
        modifier
            .size(44.dp)
            .clip(CircleShape)
            .clickable(
                enabled = enabled,
                role = Role.Button,
                onClickLabel = stringResource(R.string.recorder_open_settings),
                onClick = onClick,
            )
            .semantics { contentDescription = "Account and settings" },
        contentAlignment = Alignment.Center,
    ) {
        val initials = initials(name)
        if (imageUrl != null || initials.isEmpty()) {
            Avatar(name = name, imageUrl = imageUrl, size = 32.dp)
        } else {
            Box(
                Modifier.size(32.dp).clip(CircleShape).background(colors.quietFill),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    initials,
                    color = colors.textSecondary,
                    style = TextStyle(fontSize = 12.sp, fontWeight = FontWeight.SemiBold),
                    maxLines = 1,
                )
            }
        }
    }
}

@Composable
private fun CameraStarting() {
    val colors = CapTheme.colors
    Box(Modifier.fillMaxSize().background(colors.quietFill), contentAlignment = Alignment.Center) {
        Icon(
            painterResource(R.drawable.ic_cap_camera),
            contentDescription = null,
            modifier = Modifier.size(26.dp),
            tint = colors.textSecondary,
        )
    }
}

@Composable
private fun MicrophoneButton(
    on: Boolean,
    color: Color,
    onClick: () -> Unit,
    modifier: Modifier,
) {
    val label = stringResource(R.string.recorder_microphone)
    Box(
        modifier
            .size(52.dp)
            .toggleable(value = on, role = Role.Switch, onValueChange = { onClick() })
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(if (on) R.drawable.ic_cap_mic else R.drawable.ic_cap_mic_off),
            contentDescription = null,
            modifier = Modifier.size(26.dp),
            tint = color,
        )
    }
}

@Composable
private fun RecorderShutter(
    phase: RecorderVisualPhase,
    clock: String,
    microphoneOn: Boolean,
    enabled: Boolean,
    screenshot: Boolean,
    onShutter: () -> Unit,
    onPause: () -> Unit,
    onMicrophone: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val pill = phase == RecorderVisualPhase.Live || phase == RecorderVisualPhase.Paused
    val counting = phase == RecorderVisualPhase.Countdown
    val width by
        animateDpAsState(
            targetValue = if (pill) 244.dp else 96.dp,
            animationSpec = tween(CapMotion.PANEL_MILLIS, easing = CapEasing.springLike),
            label = "recorder-shutter-width",
        )
    val height by
        animateDpAsState(
            targetValue = if (pill) 60.dp else 96.dp,
            animationSpec = tween(CapMotion.PANEL_MILLIS, easing = CapEasing.springLike),
            label = "recorder-shutter-height",
        )
    val scale by
        animateFloatAsState(
            targetValue = if (counting) 0.9f else 1f,
            animationSpec = tween(CapMotion.PANEL_MILLIS, easing = CapEasing.springLike),
            label = "recorder-shutter-scale",
        )
    val shellColor by
        animateColorAsState(
            targetValue = if (pill) Color(0xFF191919) else CapTheme.colors.blue,
            animationSpec = tween(CapMotion.COLOR_MILLIS, easing = CapEasing.linear),
            label = "recorder-shutter-colour",
        )
    val discSize by
        animateDpAsState(
            targetValue = if (pill) 44.dp else 78.dp,
            animationSpec = tween(CapMotion.PANEL_MILLIS, easing = CapEasing.springLike),
            label = "recorder-disc-size",
        )
    val coreSize by
        animateDpAsState(
            targetValue = if (pill) 14.dp else 60.dp,
            animationSpec = tween(CapMotion.PANEL_MILLIS, easing = CapEasing.springLike),
            label = "recorder-core-size",
        )
    val discColor by
        animateColorAsState(
            targetValue =
                when (phase) {
                    RecorderVisualPhase.Live -> CapTheme.colors.record
                    RecorderVisualPhase.Paused -> Color(0xFF6E6E6E)
                    else -> CapTheme.colors.blueSoft
                },
            animationSpec = tween(CapMotion.COLOR_MILLIS, easing = CapEasing.linear),
            label = "recorder-disc-colour",
        )
    val label =
        stringResource(
            when {
                pill -> R.string.recorder_stop
                counting -> R.string.action_cancel
                screenshot -> R.string.recorder_take_screenshot
                else -> R.string.recorder_start
            }
        )
    val shellShape = CircleShape
    Box(
        modifier.size(width = 244.dp, height = 96.dp),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.width(width)
                .height(height)
                .testTag("recorder-shutter")
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .capFloatingShadow(shellShape)
                .clip(shellShape)
                .background(shellColor)
                .padding(if (pill) 7.dp else 9.dp),
            contentAlignment = Alignment.CenterStart,
        ) {
            Box(
                Modifier.size(discSize)
                    .clip(CircleShape)
                    .background(discColor)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        enabled = enabled,
                        role = Role.Button,
                        onClickLabel = label,
                        onClick = onShutter,
                    )
                    .semantics { contentDescription = label },
                contentAlignment = Alignment.Center,
            ) {
                Box(
                    Modifier.size(coreSize)
                        .clip(if (pill) RoundedCornerShape(3.dp) else CircleShape)
                        .background(Color.White)
                )
            }
            if (pill) {
                Row(
                    Modifier.padding(start = discSize).height(44.dp).width(182.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        clock,
                        modifier = Modifier.padding(start = 14.dp).width(64.dp),
                        style =
                            fittedTextStyle(
                                clock,
                                CapType.detailTitle.copy(fontFeatureSettings = "tnum"),
                                64.dp,
                                0.94f,
                            ),
                        color =
                            if (phase == RecorderVisualPhase.Paused) Color(0xFFB4B4B4)
                            else Color(0xFFEEEEEE),
                        maxLines = 1,
                        softWrap = false,
                    )
                    PillIcon(
                        icon =
                            if (phase == RecorderVisualPhase.Paused) R.drawable.ic_cap_play
                            else R.drawable.ic_cap_pause,
                        label =
                            stringResource(
                                if (phase == RecorderVisualPhase.Paused) R.string.recorder_resume
                                else R.string.recorder_pause
                            ),
                        onClick = onPause,
                    )
                    PillIcon(
                        icon =
                            if (microphoneOn) R.drawable.ic_cap_mic else R.drawable.ic_cap_mic_off,
                        label = stringResource(R.string.recorder_mute_microphone),
                        onClick = onMicrophone,
                    )
                }
            }
        }
    }
}

@Composable
private fun PillIcon(@DrawableRes icon: Int, label: String, onClick: () -> Unit) {
    Box(
        Modifier.size(44.dp)
            .clickable(role = Role.Button, onClickLabel = label, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            modifier = Modifier.size(24.dp),
            tint = Color(0xFFEEEEEE),
        )
    }
}
