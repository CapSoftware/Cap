package so.cap.mobile.features.home

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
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
import kotlinx.coroutines.flow.first
import so.cap.kit.Organization
import so.cap.kit.Space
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
    ScopeBarContent(
        organizations = session.bootstrap?.organizations.orEmpty(),
        activeOrganization = session.bootstrap?.activeOrganization,
        currentOrganizationId = session.organizationId,
        isSwitchingOrganization = session.isSwitchingOrganization,
        spaces = session.spaces,
        selected = session.libraryScope,
        onSelect = { session.select(it) },
        onSwitchOrganization = { session.switchOrganization(it) },
        modifier = modifier,
        trailing = trailing,
    )
}

@Composable
internal fun ScopeBarContent(
    organizations: List<Organization>,
    activeOrganization: Organization?,
    currentOrganizationId: String?,
    isSwitchingOrganization: Boolean,
    spaces: List<Space>,
    selected: LibraryScope,
    onSelect: (LibraryScope) -> Unit,
    onSwitchOrganization: (Organization) -> Unit,
    modifier: Modifier = Modifier,
    trailing: @Composable () -> Unit = {},
) {
    val showsOrganizations = organizations.size > 1
    val state = rememberLazyListState()
    LaunchedEffect(selected, spaces, showsOrganizations) {
        val personal = if (showsOrganizations) 1 else 0
        val target =
            selected.spaceId
                ?.let { id -> spaces.indexOfFirst { it.id == id } }
                ?.takeIf { it >= 0 }
                ?.let { personal + 1 + it } ?: personal
        val layout = snapshotFlow { state.layoutInfo }.first { it.visibleItemsInfo.isNotEmpty() }
        if (layout.visibleItemsInfo.none { it.index == target }) {
            state.scrollToItem(target)
            snapshotFlow { state.layoutInfo }
                .first { info -> info.visibleItemsInfo.any { it.index == target } }
        }
        val width =
            state.layoutInfo.visibleItemsInfo.firstOrNull { it.index == target }?.size
                ?: return@LaunchedEffect
        val centred =
            (state.layoutInfo.viewportSize.width - width) / 2 -
                state.layoutInfo.beforeContentPadding
        state.animateScrollToItem(target, scrollOffset = -centred)
    }
    Box(modifier.fillMaxWidth().defaultMinSize(minHeight = 45.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            LazyRow(
                modifier = Modifier.weight(1f).padding(end = 12.dp),
                state = state,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (organizations.size > 1) {
                    item(key = "organization") {
                        OrganizationScopeItem(
                            organizations = organizations,
                            activeOrganization = activeOrganization,
                            currentOrganizationId = currentOrganizationId,
                            isSwitchingOrganization = isSwitchingOrganization,
                            onSwitchOrganization = onSwitchOrganization,
                        )
                    }
                }
                item(key = "personal") {
                    ScopeItem(
                        title = stringResource(R.string.home_title_personal),
                        isSelected = selected == LibraryScope.Personal,
                        onClick = { onSelect(LibraryScope.Personal) },
                    )
                }
                items(spaces, key = { "space:${it.id}" }) { space ->
                    val scope = LibraryScope.Space(space.id)
                    ScopeItem(
                        title = space.name,
                        isSelected = selected == scope,
                        onClick = { onSelect(scope) },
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
private fun OrganizationScopeItem(
    organizations: List<Organization>,
    activeOrganization: Organization?,
    currentOrganizationId: String?,
    isSwitchingOrganization: Boolean,
    onSwitchOrganization: (Organization) -> Unit,
) {
    var isOpen by remember { mutableStateOf(false) }
    val label = stringResource(R.string.organization_chip_label, activeOrganization?.name.orEmpty())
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
            if (isSwitchingOrganization) {
                CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp)
            } else {
                Text(
                    text =
                        activeOrganization?.name ?: stringResource(R.string.organization_fallback),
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
                        onSwitchOrganization(organization)
                    },
                    trailingIcon =
                        if (organization.id == currentOrganizationId) {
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
