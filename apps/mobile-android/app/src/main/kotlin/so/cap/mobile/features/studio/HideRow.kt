package so.cap.mobile.features.studio

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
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
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.kit.HiddenArea
import so.cap.kit.HideStyle
import so.cap.kit.Rgb
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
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

/** One row under the video: what to do first, then how the picked area looks and when it is on. */
@Composable
internal fun HideRow(editor: StudioEditorModel, hide: HideModel, modifier: Modifier = Modifier) {
    val area = hide.current
    Row(
        modifier.padding(end = 8.dp).testTag("studio-hide-row"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BackButton(editor::closePanel)
        if (area == null) {
            HideHint(hide.areas.isEmpty())
            return@Row
        }
        StylePicker(area.style, { hide.restyle(area.id, it) }, Modifier.weight(1f))
        if (area.style == HideStyle.SOLID) ColourButton(area) { hide.recolour(area.id, it) }
        WhenButton(editor, hide, area)
    }
}

/** The styles side by side, or behind the picked one where their names don't fit in a row. */
@Composable
private fun StylePicker(
    style: HideStyle,
    onPick: (HideStyle) -> Unit,
    modifier: Modifier = Modifier,
) {
    val labels = HideStyle.entries.map { hideStyleLabel(it) }
    val measurer = rememberTextMeasurer()
    val text = CapType.secondary.copy(fontWeight = CapType.control.fontWeight)
    BoxWithConstraints(modifier) {
        val density = LocalDensity.current
        val fits =
            remember(labels, text, density, maxWidth) {
                val widest = labels.maxOf { measurer.measure(it, text).size.width }
                with(density) { widest.toDp() + 24.dp } * labels.size <= maxWidth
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
            return@BoxWithConstraints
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
private fun ColourButton(area: HiddenArea, onPick: (Rgb?) -> Unit) {
    val label =
        stringResource(
            when {
                !area.colorChosen -> R.string.hide_colour_around
                area.color == BLACK -> R.string.hide_colour_black
                else -> R.string.hide_colour_white
            }
        )
    IconButton(
        onClick = {
            onPick(if (!area.colorChosen) BLACK else if (area.color == BLACK) WHITE else null)
        },
        Modifier.size(48.dp).semantics { contentDescription = label }.testTag("hide-colour"),
    ) {
        Box(
            Modifier.size(26.dp)
                .background(Color(area.color.argb), CircleShape)
                .border(2.dp, Color.White, CircleShape)
        )
    }
}

@Composable
private fun WhenButton(editor: StudioEditorModel, hide: HideModel, area: HiddenArea) {
    var open by remember { mutableStateOf(false) }
    val from = CapFormat.timestamp(editor.timeline.outputTime(area.start))
    val to = CapFormat.timestamp(editor.timeline.outputTime(area.end))
    Box {
        CapIconButton(
            CapIcons.Clock,
            stringResource(R.string.hide_when),
            { open = true },
            Modifier.testTag("hide-when"),
        )
        CapMenu(open, { open = false }) {
            Text(
                stringResource(R.string.hide_range, from, to),
                Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                style = CapType.secondary.monospacedDigit(),
                color = CapTheme.colors.onCanvasSecondary,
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
