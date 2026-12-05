package so.cap.mobile.features.studio

import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import so.cap.kit.SocialAspect
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapType

enum class ExportFormat(@StringRes val label: Int, val aspects: List<SocialAspect?>) {
    ORIGINAL(R.string.reframe_original, listOf(null)),
    VERTICAL(R.string.reframe_vertical, listOf(SocialAspect.VERTICAL)),
    SQUARE(R.string.reframe_square, listOf(SocialAspect.SQUARE)),
    WIDE(R.string.reframe_wide, listOf(SocialAspect.WIDE)),
    ALL(
        R.string.reframe_all,
        listOf(SocialAspect.VERTICAL, SocialAspect.SQUARE, SocialAspect.WIDE),
    );

    companion object {
        val SINGLE = entries - ALL

        fun of(aspect: SocialAspect?): ExportFormat = SINGLE.first { it.aspects.single() == aspect }
    }
}

@Composable
fun AspectChips(
    options: List<ExportFormat>,
    selected: ExportFormat,
    tag: String,
    onSelect: (ExportFormat) -> Unit,
    modifier: Modifier = Modifier,
) {
    FlowRow(
        modifier,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        options.forEach { option ->
            val chosen = option == selected
            Box(
                Modifier.heightIn(min = 36.dp)
                    .clip(CircleShape)
                    .background(if (chosen) Color.White else Color.White.copy(alpha = 0.12f))
                    .selectable(
                        selected = chosen,
                        onClick = { onSelect(option) },
                        role = Role.RadioButton,
                    )
                    .padding(horizontal = 12.dp)
                    .testTag(tag + "-" + option.name.lowercase()),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    stringResource(option.label),
                    color = if (chosen) Color.Black else Color.White,
                    style = CapType.metadataStrong,
                    maxLines = 1,
                )
            }
        }
    }
}
