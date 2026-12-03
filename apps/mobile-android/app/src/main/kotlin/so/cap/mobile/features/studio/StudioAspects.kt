package so.cap.mobile.features.studio

import androidx.annotation.StringRes
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.kit.SocialAspect
import so.cap.mobile.R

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
    Row(
        modifier.horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        options.forEach { option ->
            FilterChip(
                selected = option == selected,
                onClick = { onSelect(option) },
                label = { Text(stringResource(option.label)) },
                colors =
                    FilterChipDefaults.filterChipColors(
                        containerColor = Color.White.copy(alpha = 0.16f),
                        labelColor = Color.White,
                        selectedContainerColor = Color.White,
                        selectedLabelColor = Color.Black,
                    ),
                border = null,
                modifier = Modifier.testTag(tag + "-" + option.name.lowercase()),
            )
        }
    }
}
