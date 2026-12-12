package so.cap.mobile.features.studio

import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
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
fun ExportFormatChoices(
    selected: ExportFormat,
    tag: String,
    onSelect: (ExportFormat) -> Unit,
    modifier: Modifier = Modifier,
) {
    EditorPicker(
        title = stringResource(R.string.export_format),
        options = ExportFormat.entries.map { it to stringResource(it.label) },
        selected = selected,
        onSelect = onSelect,
        tag = tag,
        modifier = modifier,
    )
}
