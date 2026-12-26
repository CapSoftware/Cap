package so.cap.mobile.features.studio

import androidx.annotation.StringRes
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
