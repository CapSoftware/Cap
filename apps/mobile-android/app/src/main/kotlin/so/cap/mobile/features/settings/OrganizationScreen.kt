package so.cap.mobile.features.settings

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapRadioRow
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun OrganizationScreen(
    session: SessionModel,
    onBack: () -> Unit,
    onOpenSettings: () -> Unit,
) {
    DesignedSettingsPage(
        title = stringResource(R.string.organisation_title),
        description = stringResource(R.string.organisation_subtitle),
        onBack = onBack,
    ) {
        val organizations = session.bootstrap?.organizations.orEmpty()
        val activeId = session.organizationId
        if (organizations.isEmpty()) {
            CapHairline()
            Row(
                Modifier.fillMaxWidth().defaultMinSize(minHeight = 76.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (session.bootstrap == null) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(20.dp),
                        color = CapTheme.colors.textSecondary,
                        strokeWidth = 2.dp,
                    )
                } else {
                    Text(
                        text = stringResource(R.string.organization_fallback),
                        color = CapTheme.colors.textSecondary,
                        style = CapType.body,
                    )
                }
            }
        } else {
            CapHairline()
            organizations.forEach { organization ->
                CapRadioRow(
                    title = organization.name,
                    subtitle = organization.role.displayName,
                    selected = organization.id == activeId,
                    onClick = {
                        if (organization.id != activeId && !session.isSwitchingOrganization) {
                            session.switchOrganization(organization)
                        }
                    },
                )
            }
        }
        Spacer(Modifier.height(20.dp))
        Text(
            text = stringResource(R.string.organisation_footer),
            color = CapTheme.colors.textSecondary,
            style = CapType.metadata,
        )
        Spacer(Modifier.height(28.dp))
        Text(
            text = stringResource(R.string.settings_more),
            modifier = Modifier.padding(bottom = 8.dp),
            color = CapTheme.colors.textSecondary,
            style = CapType.small.copy(fontWeight = FontWeight.Medium),
        )
        CapHairline()
        Row(
            Modifier.fillMaxWidth()
                .defaultMinSize(minHeight = 52.dp)
                .clickable(onClick = onOpenSettings),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = stringResource(R.string.organisation_manage),
                color = MaterialTheme.colorScheme.onSurface,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                style = CapType.body.copy(fontWeight = FontWeight.Medium),
            )
            Icon(
                painter = painterResource(R.drawable.ic_cap_chevron_right),
                contentDescription = null,
                modifier = Modifier.size(18.dp),
                tint = CapTheme.colors.textSecondary,
            )
        }
        CapHairline()
    }
}
