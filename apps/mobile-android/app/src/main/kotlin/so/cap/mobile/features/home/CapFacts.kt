package so.cap.mobile.features.home

import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.text
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capIconSize

/**
 * The line under a Cap's title, the same on a card and on its page: who can open it, in a word if
 * that isn't everyone with the link, then a [name], when it was [made] and its [views]. What
 * doesn't fit is left out from the end, the views first and then the day, because a word cut in
 * half says nothing. Only a name may end in dots.
 */
@Composable
internal fun CapFacts(
    access: CapAccess,
    name: String?,
    made: String,
    views: String?,
    modifier: Modifier = Modifier,
    style: TextStyle = CapType.caption,
) {
    val colors = CapTheme.colors
    val isOpen = access == CapAccess.Public
    val label = stringResource(access.label)
    val facts = listOfNotNull(name, made, views)
    val spoken = (listOf(label) + facts).joinToString(" · ")
    @Composable
    fun Words(words: String, color: Color) {
        Text(
            words,
            color = color,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            style = style,
        )
    }
    Layout(
        modifier = modifier.clearAndSetSemantics { text = AnnotatedString(spoken) },
        content = {
            Icon(
                painterResource(access.icon),
                contentDescription = null,
                modifier = Modifier.size(capIconSize(14.dp)),
                tint = if (isOpen) colors.onCanvasSecondary else colors.onCanvas,
            )
            Words(if (isOpen) "" else label, colors.onCanvas)
            facts.forEachIndexed { index, fact ->
                Words(if (isOpen && index == 0) fact else " · $fact", colors.onCanvasSecondary)
            }
        },
    ) { parts, constraints ->
        val gap = 4.dp.roundToPx()
        val mark = parts[0].measure(Constraints())
        var left = (constraints.maxWidth - mark.width - gap).coerceAtLeast(0)
        val shown = mutableListOf(parts[1].measure(Constraints(maxWidth = left)))
        left -= shown.single().width
        for ((index, fact) in parts.drop(2).withIndex()) {
            val fits = fact.maxIntrinsicWidth(Constraints.Infinity) <= left
            val isOnlyFact = isOpen && index == 0
            val isShortName = name != null && index == 0 && left >= SHORTEST_NAME.roundToPx()
            if (!fits && !isOnlyFact && !isShortName) break
            shown += fact.measure(Constraints(maxWidth = left)).also { left -= it.width }
        }
        val height = maxOf(mark.height, shown.maxOf { it.height })
        layout(constraints.maxWidth, height) {
            mark.placeRelative(0, (height - mark.height) / 2)
            var x = mark.width + gap
            for (part in shown) {
                part.placeRelative(x, (height - part.height) / 2)
                x += part.width
            }
        }
    }
}

private val SHORTEST_NAME = 72.dp
