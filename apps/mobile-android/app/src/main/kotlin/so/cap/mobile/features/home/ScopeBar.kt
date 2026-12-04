package so.cap.mobile.features.home

import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.Organization
import so.cap.mobile.R
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun ScopeBar(
    session: SessionModel,
    modifier: Modifier = Modifier,
    trailing: @Composable () -> Unit = {},
) {
    val organizations = session.bootstrap?.organizations.orEmpty()
    val spaces = session.spaces
    val selected = session.libraryScope
    Box(modifier.fillMaxWidth().height(45.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Row(
                modifier =
                    Modifier.weight(1f)
                        .horizontalScroll(rememberScrollState())
                        .padding(end = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (organizations.size > 1) {
                    OrganizationScopeItem(session, organizations)
                }
                ScopeItem(
                    title = stringResource(R.string.home_title_personal),
                    isSelected = selected == LibraryScope.Personal,
                    onClick = { session.select(LibraryScope.Personal) },
                )
                spaces.forEach { space ->
                    val scope = LibraryScope.Space(space.id)
                    ScopeItem(
                        title = space.name,
                        isSelected = selected == scope,
                        onClick = { session.select(scope) },
                    )
                }
            }
            trailing()
        }
        CapHairline(Modifier.align(Alignment.BottomCenter))
    }
}

@Composable
private fun ScopeItem(title: String, isSelected: Boolean, onClick: () -> Unit) {
    val underline = MaterialTheme.colorScheme.onSurface
    Text(
        text = title,
        modifier =
            Modifier.padding(end = 22.dp)
                .defaultMinSize(minHeight = CapTheme.touchTarget)
                .selectable(selected = isSelected, onClick = onClick, role = Role.Tab)
                .drawBehind {
                    if (isSelected) {
                        drawRect(
                            color = underline,
                            topLeft = Offset(0f, size.height - 2.dp.toPx()),
                            size = Size(size.width, 2.dp.toPx()),
                        )
                    }
                }
                .padding(top = 12.dp, bottom = 10.dp),
        color =
            if (isSelected) MaterialTheme.colorScheme.onSurface else CapTheme.colors.textSecondary,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        style =
            CapType.body.copy(
                fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium
            ),
    )
}

@Composable
private fun OrganizationScopeItem(session: SessionModel, organizations: List<Organization>) {
    var isOpen by remember { mutableStateOf(false) }
    val active = session.bootstrap?.activeOrganization
    val label = stringResource(R.string.organization_chip_label, active?.name.orEmpty())
    Box(Modifier.padding(end = 22.dp)) {
        Row(
            modifier =
                Modifier.defaultMinSize(minHeight = CapTheme.touchTarget)
                    .clickable(
                        onClickLabel = stringResource(R.string.organization_switch_action),
                        role = Role.DropdownList,
                        onClick = { isOpen = true },
                    )
                    .clearAndSetSemantics { contentDescription = label }
                    .padding(top = 12.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (session.isSwitchingOrganization) {
                CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp)
            } else {
                Text(
                    text = active?.name ?: stringResource(R.string.organization_fallback),
                    color = CapTheme.colors.textSecondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    style = CapType.body.copy(fontWeight = FontWeight.Medium),
                )
                Icon(
                    painter = painterResource(R.drawable.ic_cap_chevron_down),
                    contentDescription = null,
                    modifier = Modifier.padding(start = 4.dp).size(12.dp),
                    tint = CapTheme.colors.textSecondary,
                )
            }
        }
        DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) {
            Text(
                text = stringResource(R.string.organization_switch_title),
                modifier =
                    Modifier.padding(horizontal = 12.dp, vertical = 8.dp).semantics { heading() },
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = CapType.small,
            )
            organizations.forEach { organization ->
                DropdownMenuItem(
                    text = { Text(organization.name) },
                    onClick = {
                        isOpen = false
                        session.switchOrganization(organization)
                    },
                    trailingIcon =
                        if (organization.id == session.organizationId) {
                            {
                                Icon(
                                    painterResource(R.drawable.ic_cap_check),
                                    contentDescription =
                                        stringResource(R.string.organization_current),
                                )
                            }
                        } else {
                            null
                        },
                )
            }
        }
    }
}
