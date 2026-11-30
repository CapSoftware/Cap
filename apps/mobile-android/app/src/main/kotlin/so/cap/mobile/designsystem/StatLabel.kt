package so.cap.mobile.designsystem

import androidx.annotation.DrawableRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.mobile.R

@Composable
fun StatLabel(
    value: Int,
    @DrawableRes icon: Int,
    noun: String,
    modifier: Modifier = Modifier,
) {
    val label = stringResource(R.string.stat_label, value, noun)
    val style = LocalTextStyle.current.monospacedDigit()
    val iconSize = with(LocalDensity.current) { style.fontSize.toDp() }
    Row(
        modifier = modifier.clearAndSetSemantics { contentDescription = label },
        horizontalArrangement = Arrangement.spacedBy(3.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painter = painterResource(icon),
            contentDescription = null,
            modifier = Modifier.size(iconSize),
        )
        Text(text = CapFormat.count(value), style = style)
    }
}
