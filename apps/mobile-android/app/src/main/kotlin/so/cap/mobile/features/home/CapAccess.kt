package so.cap.mobile.features.home

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.dp
import so.cap.kit.CapSummary
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capIconSize

/** Who can open a Cap. The same mark and word say so on every card and on the Cap's page. */
enum class CapAccess(@StringRes val label: Int, @DrawableRes val icon: Int) {
    Public(R.string.cap_public, CapIcons.Globe),
    Password(R.string.cap_password_label, CapIcons.Key),
    Organisation(R.string.cap_organisation, CapIcons.Organization),
    Private(R.string.cap_private, CapIcons.Lock);

    companion object {
        fun of(cap: CapSummary): CapAccess =
            when {
                !cap.isPublic -> Private
                cap.isProtected -> Password
                cap.linkRestricted == true -> Organisation
                else -> Public
            }
    }
}

@Composable
fun CapAccessMark(
    access: CapAccess,
    modifier: Modifier = Modifier,
    color: Color = CapTheme.colors.onCanvasSecondary,
    style: TextStyle = CapType.secondary,
) {
    Row(
        modifier,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painterResource(access.icon),
            contentDescription = null,
            modifier = Modifier.size(capIconSize(15.dp)),
            tint = color,
        )
        Text(stringResource(access.label), color = color, style = style, maxLines = 1)
    }
}
