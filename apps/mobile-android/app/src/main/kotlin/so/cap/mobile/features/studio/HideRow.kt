package so.cap.mobile.features.studio

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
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
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.kit.HiddenArea
import so.cap.kit.HideStyle
import so.cap.kit.Rgb
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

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
    Box(modifier.heightIn(min = 72.dp), contentAlignment = Alignment.CenterStart) {
        if (area == null) {
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(
                    stringResource(
                        if (hide.areas.isEmpty()) R.string.hide_hint else R.string.hide_hint_more
                    ),
                    style = CapType.bodyText,
                    color = Color.White,
                )
                Text(
                    stringResource(R.string.hide_for_good),
                    style = CapType.secondary,
                    color = CapTheme.colors.onCanvasSecondary,
                )
            }
            return@Box
        }
        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            StylePicker(area, { hide.restyle(area.id, it) }, Modifier.weight(1f))
            if (area.style == HideStyle.SOLID) ColourButton(area) { hide.recolour(area.id, it) }
            WhenButton(editor, hide, area)
        }
    }
}

@Composable
private fun StylePicker(
    area: HiddenArea,
    onPick: (HideStyle) -> Unit,
    modifier: Modifier = Modifier,
) {
    val haptics = LocalHapticFeedback.current
    val shape = RoundedCornerShape(CapTheme.controlRadius)
    Row(
        modifier.clip(shape).background(CapTheme.colors.viewer).padding(4.dp).selectableGroup(),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        for (style in HideStyle.entries) {
            val picked = style == area.style
            Box(
                Modifier.weight(1f)
                    .heightIn(min = 48.dp)
                    .clip(RoundedCornerShape(9.dp))
                    .background(if (picked) CapTheme.colors.selectedTray else Color.Transparent)
                    .selectable(picked, role = Role.RadioButton) {
                        haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                        onPick(style)
                    }
                    .testTag("hide-style-" + style.name.lowercase()),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    hideStyleLabel(style),
                    Modifier.padding(horizontal = 4.dp),
                    style = CapType.control,
                    color = if (picked) Color.White else CapTheme.colors.onCanvasSecondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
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
    val label = stringResource(R.string.hide_when)
    Box {
        IconButton(
            onClick = { open = true },
            Modifier.size(48.dp).semantics { contentDescription = label }.testTag("hide-when"),
        ) {
            Icon(painterResource(R.drawable.ic_schedule), null, Modifier.size(24.dp), Color.White)
        }
        DropdownMenu(open, { open = false }, containerColor = CapTheme.colors.selectedTray) {
            Text(
                stringResource(R.string.hide_range, from, to),
                Modifier.padding(horizontal = 16.dp, vertical = 8.dp).widthIn(min = 140.dp),
                style = CapType.secondary,
                color = CapTheme.colors.onCanvasSecondary,
            )
            for ((text, act) in
                listOf(
                    R.string.hide_from_here to hide::startHere,
                    R.string.hide_until_here to hide::endHere,
                    R.string.hide_throughout to hide::hideThroughout,
                )) {
                DropdownMenuItem(
                    text = { Text(stringResource(text), style = CapType.bodyText) },
                    onClick = {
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
