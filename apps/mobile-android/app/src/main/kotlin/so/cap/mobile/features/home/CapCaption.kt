package so.cap.mobile.features.home

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.delay
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.UploadPhase
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun CapCaption(
    cap: CapSummary,
    stamp: String,
    owned: Boolean,
    titleLines: Int,
    modifier: Modifier = Modifier,
    titleStyle: TextStyle = CapType.control,
    marks: List<IntRange> = emptyList(),
) {
    val title = cap.title.ifEmpty { stringResource(R.string.cap_untitled) }
    Column(modifier) {
        Text(
            text = marked(title, marks),
            color = CapTheme.colors.onCanvas,
            maxLines = titleLines,
            overflow = TextOverflow.Ellipsis,
            style = titleStyle,
        )
        Text(
            text = capDetail(cap, stamp, owned),
            modifier = Modifier.padding(top = 1.dp),
            color = CapTheme.colors.onCanvasSecondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            style = CapType.caption,
        )
    }
}

@Composable
internal fun marked(text: String, marks: List<IntRange>): AnnotatedString {
    val colors = CapTheme.colors
    val style = SpanStyle(color = colors.link, background = colors.blueSoft.copy(alpha = 0.28f))
    return remember(text, marks, style) {
        buildAnnotatedString {
            append(text)
            marks.forEach { addStyle(style, it.first, (it.last + 1).coerceAtMost(text.length)) }
        }
    }
}

@Composable
internal fun capDetail(cap: CapSummary, stamp: String, owned: Boolean): String {
    val upload = cap.upload
    return when {
        upload != null && upload.phase == UploadPhase.ERROR ->
            upload.processingError ?: upload.statusText
        upload != null && cap.isProcessing -> upload.statusText
        !owned && cap.ownerName.isNotEmpty() -> "${cap.ownerName} · $stamp"
        cap.viewCount == 0 -> stamp
        else -> {
            val count = CapFormat.count(cap.viewCount)
            val views = pluralStringResource(R.plurals.library_views, cap.viewCount, count)
            "$stamp · $views"
        }
    }
}

@Composable
internal fun CopyLinkButton(title: String, onCopy: () -> Unit, modifier: Modifier = Modifier) {
    var copies by remember { mutableIntStateOf(0) }
    var shown by remember { mutableIntStateOf(0) }
    val copied = copies != shown
    LaunchedEffect(copies) {
        if (copies > 0) {
            delay(COPIED_FOR)
            shown = copies
        }
    }
    val label = stringResource(R.string.library_copy_title_link, title)
    val done = stringResource(R.string.cap_link_copied)
    Box(
        modifier =
            modifier
                .size(CapTheme.touchTarget)
                .clickable(role = Role.Button) {
                    copies += 1
                    onCopy()
                }
                .semantics {
                    contentDescription = label
                    if (copied) {
                        stateDescription = done
                        liveRegion = LiveRegionMode.Polite
                    }
                },
        contentAlignment = Alignment.Center,
    ) {
        AnimatedContent(
            targetState = copied,
            transitionSpec = {
                (scaleIn(CapMotion.bouncy(), initialScale = 0.4f) + fadeIn(CapMotion.fade()))
                    .togetherWith(scaleOut(CapMotion.snappy(), 0.6f) + fadeOut(CapMotion.fade()))
            },
        ) { isCopied ->
            Icon(
                painterResource(if (isCopied) CapIcons.Check else CapIcons.Link),
                contentDescription = null,
                modifier = Modifier.size(20.dp),
                tint =
                    if (isCopied) CapTheme.colors.link else CapTheme.colors.onCanvasSecondary,
            )
        }
    }
}

private val COPIED_FOR = 1600.milliseconds
