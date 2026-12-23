package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapSecondaryButton
import so.cap.mobile.designsystem.CapTextAction
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun OrganizationScreen(
    session: SessionModel,
    onBack: () -> Unit,
    onOpenSettings: () -> Unit,
) {
    val organizations = session.bootstrap?.organizations.orEmpty()
    val active = organizations.firstOrNull { it.id == session.organizationId }
    var pendingId by remember(session, session.organizationId) { mutableStateOf<String?>(null) }
    val target = organizations.firstOrNull { it.id == pendingId }
    val busy = session.isSwitchingOrganization
    SettingsPage(
        title = stringResource(R.string.organisation_title),
        onBack = onBack,
        onRefresh = { session.reloadBootstrap().join() },
        footer = { SettingsNote(stringResource(R.string.organisation_footer)) },
    ) {
        SettingsHeading(stringResource(R.string.organisation_choose))
        SettingsNote(stringResource(R.string.organisation_subtitle))
        if (organizations.isEmpty()) {
            val error = session.bootstrapError
            when {
                error != null ->
                    SettingsFailure(
                        stringResource(R.string.organization_unavailable),
                        error.description,
                    ) {
                        session.reloadBootstrap()
                    }
                session.bootstrap == null -> SettingsLoading()
                else ->
                    SettingsNote(
                        stringResource(R.string.organisation_empty),
                        Modifier.padding(top = 24.dp),
                    )
            }
        }
        Column(Modifier.padding(top = 16.dp).selectableGroup()) {
            organizations.forEach { organization ->
                val selected = organization.id == active?.id
                Row(
                    Modifier.fillMaxWidth()
                        .heightIn(min = 76.dp)
                        .selectable(selected, enabled = !busy, role = Role.RadioButton) {
                            if (!selected) pendingId = organization.id
                        }
                        .padding(vertical = 12.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(organization.name, style = CapType.control)
                        SettingsNote(organization.role.displayName)
                    }
                    if (selected) {
                        Icon(
                            painterResource(CapIcons.Check),
                            null,
                            Modifier.size(22.dp),
                            tint = CapTheme.colors.link,
                        )
                    }
                }
                CapHairline()
            }
        }
        if (busy) SettingsLoading()
        if (active != null) {
            CapSecondaryButton(
                text =
                    stringResource(
                        if (active.role.canManage) R.string.organisation_manage
                        else R.string.organisation_view,
                        active.name,
                    ),
                onClick = onOpenSettings,
                modifier = Modifier.fillMaxWidth().padding(top = 24.dp),
                enabled = !busy,
            )
        }
    }
    if (target != null && !busy) {
        SettingsSheet(stringResource(R.string.organisation_switch_title), { pendingId = null }) {
            SettingsNote(stringResource(R.string.organisation_switch_detail, target.name))
            CapPrimaryButton(
                stringResource(R.string.organisation_switch, target.name),
                {
                    pendingId = null
                    session.switchOrganization(target)
                },
                Modifier.fillMaxWidth(),
            )
            if (active != null) {
                CapTextAction(
                    stringResource(R.string.organisation_stay, active.name),
                    { pendingId = null },
                    Modifier.fillMaxWidth(),
                )
            }
        }
    }
}
