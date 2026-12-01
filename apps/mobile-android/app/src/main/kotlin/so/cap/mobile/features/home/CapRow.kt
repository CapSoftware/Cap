package so.cap.mobile.features.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapThumbnail
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.StatLabel
import so.cap.mobile.designsystem.monospacedDigit

@Composable
fun CapRow(
    cap: CapSummary,
    userId: String,
    isSelected: Boolean,
    onClick: () -> Unit,
    onAction: (CapAction) -> Unit,
    modifier: Modifier = Modifier,
) {
    val owned = cap.isOwned(userId)
    val highlight =
        if (isSelected) MaterialTheme.colorScheme.primary.copy(alpha = 0.14f) else Color.Transparent
    CapPressable(
        cap,
        owned,
        onClick,
        onAction,
        modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp)).background(highlight).semantics {
            selected = isSelected
        },
    ) {
        Row(
            modifier = Modifier.padding(8.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Box(Modifier.width(116.dp)) {
                CapThumbnail(cap = cap, cornerRadius = 10.dp, showsBadges = false)
                val duration = CapFormat.duration(cap.durationSeconds)
                if (duration != null && !cap.isProcessing) {
                    val label = stringResource(R.string.thumbnail_duration_label, duration)
                    Text(
                        text = duration,
                        modifier =
                            Modifier.align(Alignment.BottomEnd)
                                .padding(5.dp)
                                .background(Color.Black.copy(alpha = 0.55f), CircleShape)
                                .padding(horizontal = 5.dp, vertical = 2.dp)
                                .clearAndSetSemantics { contentDescription = label },
                        color = Color.White,
                        style =
                            CapType.caption2
                                .copy(fontWeight = FontWeight.SemiBold)
                                .monospacedDigit(),
                    )
                }
            }
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(
                    text = cap.title.ifEmpty { stringResource(R.string.cap_untitled) },
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    style = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold),
                )
                CompositionLocalProvider(
                    LocalContentColor provides MaterialTheme.colorScheme.onSurfaceVariant,
                    LocalTextStyle provides CapType.caption,
                ) {
                    Text(
                        text =
                            if (!owned && cap.ownerName.isNotEmpty()) {
                                "${cap.ownerName} · ${CapFormat.relative(cap.createdAt)}"
                            } else {
                                CapFormat.relative(cap.createdAt)
                            },
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        CompositionLocalProvider(
                            LocalTextStyle provides
                                CapType.caption.copy(fontWeight = FontWeight.Medium)
                        ) {
                            if (owned) {
                                StatLabel(
                                    cap.viewCount,
                                    R.drawable.ic_visibility,
                                    stringResource(R.string.stat_views),
                                )
                            }
                            if (cap.commentCount > 0) {
                                StatLabel(
                                    cap.commentCount,
                                    R.drawable.ic_chat_bubble,
                                    stringResource(R.string.stat_comments),
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}
