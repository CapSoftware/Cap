package so.cap.mobile.features.studio

import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.kit.HiddenArea
import so.cap.kit.HideStyle
import so.cap.kit.Rgb
import so.cap.kit.played
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapSegmented
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

@Composable
internal fun hideStyleLabel(style: HideStyle): String =
    stringResource(
        when (style) {
            HideStyle.BLUR -> R.string.hide_blur
            HideStyle.PIXELATE -> R.string.hide_pixelate
            HideStyle.SOLID -> R.string.hide_solid
        }
    )

/** One row under the video: what to do first, then what can be done to the picked area. */
@Composable
internal fun HideRow(editor: StudioEditorModel, hide: HideModel, modifier: Modifier = Modifier) {
    val area = hide.current
    val button = ActionWidth * LocalDensity.current.fontScale.coerceIn(1f, 1.4f)
    Row(
        modifier.padding(end = 8.dp).testTag("studio-hide-row"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BackButton(editor::closePanel)
        if (area == null) {
            HideHint(hide.areas.none { hide.shown(it) != null })
            return@Row
        }
        BoxWithConstraints(Modifier.weight(1f)) {
            val solid = area.style == HideStyle.SOLID
            Row(verticalAlignment = Alignment.CenterVertically) {
                StylePicker(
                    area.style,
                    { hide.restyle(area.id, it) },
                    room = this@BoxWithConstraints.maxWidth - button,
                    Modifier.weight(1f),
                )
                if (solid)
                    ColourButton(
                        area,
                        { hide.colourAround(area.boxAt(hide.time)) ?: area.color },
                        button,
                    ) {
                        hide.recolour(area.id, it)
                    }
            }
        }
        WhenButton(editor, hide, area, button)
        ActionButton(
            StudioAction(
                stringResource(R.string.studio_delete),
                CapIcons.Delete,
                "hide-remove",
                onClick = { hide.remove(area.id) },
            ),
            width = button,
        )
    }
}

/** The styles side by side, or behind the picked one where their names don't fit in a row. */
@Composable
private fun StylePicker(
    style: HideStyle,
    onPick: (HideStyle) -> Unit,
    room: Dp,
    modifier: Modifier = Modifier,
) {
    val labels = HideStyle.entries.map { hideStyleLabel(it) }
    val measurer = rememberTextMeasurer()
    val text = CapType.secondary.copy(fontWeight = CapType.control.fontWeight)
    Box(modifier) {
        val density = LocalDensity.current
        val fits =
            remember(labels, text, density, room) {
                val widest = labels.maxOf { measurer.measure(it, text).size.width }
                with(density) { widest.toDp() + 24.dp } * labels.size <= room
            }
        if (fits) {
            CapSegmented(
                HideStyle.entries,
                style,
                onPick,
                Modifier.testTag("hide-style"),
                role = Role.RadioButton,
            ) {
                labels[it.ordinal]
            }
            return@Box
        }
        var open by remember { mutableStateOf(false) }
        Row(
            Modifier.clip(RoundedCornerShape(14.dp))
                .background(CapTheme.colors.panel)
                .clickable(role = Role.DropdownList) { open = true }
                .heightIn(min = 48.dp)
                .padding(horizontal = 16.dp)
                .testTag("hide-style"),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(labels[style.ordinal], style = text, color = CapTheme.colors.onCanvas)
            Icon(
                painterResource(CapIcons.ChevronDown),
                null,
                Modifier.size(20.dp),
                CapTheme.colors.onCanvasSecondary,
            )
        }
        CapMenu(open, { open = false }) {
            for (choice in HideStyle.entries) CapMenuItem(
                labels[choice.ordinal],
                {
                    open = false
                    onPick(choice)
                },
                selected = choice == style,
            )
        }
    }
}

@Composable
private fun HideHint(first: Boolean) {
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(
            stringResource(if (first) R.string.hide_hint else R.string.hide_hint_more),
            style = CapType.control,
            color = CapTheme.colors.onCanvas,
            maxLines = 2,
        )
        if (LocalDensity.current.fontScale <= 1.2f)
            Text(
                stringResource(R.string.hide_for_good),
                style = CapType.secondary,
                color = CapTheme.colors.onCanvasSecondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
    }
}

@Composable
private fun ColourButton(
    area: HiddenArea,
    around: () -> Rgb,
    width: Dp,
    onPick: (Rgb?) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    val label = stringResource(R.string.hide_colour)
    Box {
        Column(
            Modifier.width(width)
                .fillMaxHeight()
                .testTag("hide-colour")
                .clip(RoundedCornerShape(12.dp))
                .clickable(role = Role.Button) { open = true },
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(5.dp, Alignment.CenterVertically),
        ) {
            Swatch(area.color, 22.dp)
            Text(label, style = CapType.caption, color = Color.White, maxLines = 1)
        }
        CapMenu(open, { open = false }) {
            val match = remember { around() }
            fun pick(colour: Rgb?) {
                open = false
                onPick(colour)
            }
            ColourItem(R.string.hide_colour_around, match, !area.colorChosen) { pick(null) }
            ColourItem(R.string.hide_colour_black, BLACK, area.isColoured(BLACK)) { pick(BLACK) }
            ColourItem(R.string.hide_colour_white, WHITE, area.isColoured(WHITE)) { pick(WHITE) }
        }
    }
}

@Composable
private fun ColourItem(@StringRes text: Int, colour: Rgb, chosen: Boolean, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = CapTheme.touchTarget)
            .selectable(chosen, role = Role.RadioButton, onClick = onClick)
            .padding(horizontal = 16.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Swatch(colour, 20.dp)
        Text(
            stringResource(text),
            Modifier.weight(1f),
            style = CapType.control,
            color = CapTheme.colors.onCanvas,
        )
        if (chosen)
            Icon(painterResource(CapIcons.Check), null, Modifier.size(20.dp), CapTheme.colors.link)
    }
}

private fun HiddenArea.isColoured(colour: Rgb) = colorChosen && color == colour

@Composable
private fun Swatch(colour: Rgb, size: Dp) {
    Box(
        Modifier.size(size)
            .background(Color(colour.argb), CircleShape)
            .border(1.5.dp, CapTheme.colors.onCanvasSecondary, CircleShape)
    )
}

@Composable
private fun WhenButton(
    editor: StudioEditorModel,
    hide: HideModel,
    area: HiddenArea,
    width: Dp,
) {
    var open by remember { mutableStateOf(false) }
    val from = CapFormat.timestamp(editor.timeline.outputTime(area.start))
    val to = CapFormat.timestamp(editor.timeline.outputTime(area.end))
    Box {
        ActionButton(
            StudioAction(
                stringResource(R.string.hide_when),
                CapIcons.Clock,
                "hide-when",
                onClick = { open = true },
            ),
            width = width,
        )
        CapMenu(open, { open = false }) {
            Text(
                stringResource(R.string.hide_range, from, to),
                Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                style = CapType.secondary.monospacedDigit(),
                color = CapTheme.colors.onCanvasSecondary,
            )
            val before =
                editor.hideHints.earlier[area.id]
                    ?.takeIf { it.from < area.start }
                    ?.let { editor.timeline.played(it.from, area.start).firstOrNull() }
            if (before != null)
                CapMenuItem(
                    stringResource(R.string.hide_earlier, CapFormat.timestamp(before.start)),
                    {
                        open = false
                        editor.hideEarlier(area.id)
                    },
                )
            for ((text, act) in
                listOf(
                    R.string.hide_from_here to hide::startHere,
                    R.string.hide_until_here to hide::endHere,
                    R.string.hide_throughout to hide::hideThroughout,
                )) {
                CapMenuItem(
                    stringResource(text),
                    {
                        open = false
                        act(area.id)
                    },
                )
            }
        }
    }
}

private val BLACK = Rgb(0, 0, 0)
private val WHITE = Rgb(255, 255, 255)
