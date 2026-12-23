package so.cap.mobile.features.home

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.Organization
import so.cap.kit.Space
import so.cap.mobile.R
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapRadioRow
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun ScopeBar(
    session: SessionModel,
    modifier: Modifier = Modifier,
    compact: Boolean = false,
    inPane: Boolean = false,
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
        compact = compact,
        inPane = inPane,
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
    compact: Boolean = false,
    inPane: Boolean = false,
    trailing: @Composable () -> Unit = {},
) {
    val showsOrganizations = organizations.size > 1
    Column(modifier.fillMaxWidth()) {
        val smallTitle = compact || LocalDensity.current.fontScale > 1.3f
        Row(
            modifier =
                Modifier.fillMaxWidth()
                    .padding(horizontal = CapTheme.compactMargin)
                    .heightIn(min = if (smallTitle) 48.dp else 76.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                stringResource(R.string.library_title),
                modifier = Modifier.padding(end = 12.dp).semantics { heading() },
                style = if (smallTitle) CapType.panelHeading else CapType.libraryTitle,
                color = CapTheme.colors.onCanvas,
            )
            if (showsOrganizations) {
                OrganizationScopeItem(
                    organizations = organizations,
                    activeOrganization = activeOrganization,
                    currentOrganizationId = currentOrganizationId,
                    isSwitchingOrganization = isSwitchingOrganization,
                    onSwitchOrganization = onSwitchOrganization,
                    modifier = Modifier.weight(1f),
                )
            }
        }
        FlowRow(
            modifier = Modifier.fillMaxWidth().padding(horizontal = CapTheme.compactMargin),
            horizontalArrangement = Arrangement.SpaceBetween,
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            BoxWithConstraints(Modifier.padding(end = 16.dp)) {
                val personal = stringResource(R.string.home_title_personal)
                val choices =
                    remember(personal, spaces) {
                        listOf(LibraryScope.Personal to personal) +
                            spaces.map { LibraryScope.Space(it.id) to it.name }
                    }
                val measurer = rememberTextMeasurer()
                val gap = 10.dp
                val minimum = with(LocalDensity.current) { CapTheme.touchTarget.roundToPx() }
                val room =
                    constraints.maxWidth -
                        with(LocalDensity.current) { gap.roundToPx() } * spaces.size
                fun fits(): Boolean {
                    if (minimum * choices.size > room) return false
                    return choices.sumOf { (scope, title) ->
                        val style = scopeStyle(scope == selected)
                        measurer
                            .measure(title, style, maxLines = 1)
                            .size
                            .width
                            .coerceAtLeast(minimum)
                    } <= room
                }
                if (choices.size > 1 && (inPane || !fits())) {
                    ScopePicker(choices, selected, onSelect)
                } else {
                    Row(
                        Modifier.selectableGroup(),
                        horizontalArrangement = Arrangement.spacedBy(gap),
                    ) {
                        choices.forEach { (scope, title) ->
                            ScopeItem(title, selected == scope) { onSelect(scope) }
                        }
                    }
                }
            }
            trailing()
        }
        CapHairline()
    }
}

private fun scopeStyle(selected: Boolean) =
    CapType.control.copy(fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal)

@Composable
private fun ScopePicker(
    choices: List<Pair<LibraryScope, String>>,
    selected: LibraryScope,
    onSelect: (LibraryScope) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    val label = stringResource(R.string.library_choose_space)
    val current = choices.firstOrNull { it.first == selected } ?: choices.first()
    Row(
        modifier =
            Modifier.defaultMinSize(minWidth = CapTheme.touchTarget, minHeight = 54.dp)
                .selectable(selected = true, role = Role.DropdownList, onClick = { open = true })
                .semantics { heading() },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            current.second,
            modifier = Modifier.weight(1f, fill = false),
            style = CapType.control,
            color = CapTheme.colors.link,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        Icon(
            painterResource(CapIcons.ChevronDown),
            contentDescription = label,
            modifier = Modifier.padding(start = 6.dp).size(16.dp),
            tint = CapTheme.colors.link,
        )
    }
    if (open) {
        LibrarySheet(
            title = label,
            closeLabel = stringResource(R.string.library_done),
            onDismiss = { open = false },
        ) {
            Column(Modifier.selectableGroup()) {
                choices.forEach { (scope, title) ->
                    CapRadioRow(
                        title,
                        selected = scope == selected,
                        onClick = {
                            open = false
                            onSelect(scope)
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun ScopeItem(title: String, isSelected: Boolean, onClick: () -> Unit) {
    val underline = CapTheme.colors.action
    Text(
        text = title,
        modifier =
            Modifier.defaultMinSize(minWidth = CapTheme.touchTarget, minHeight = 54.dp)
                .selectable(selected = isSelected, onClick = onClick, role = Role.Tab)
                .semantics { if (isSelected) heading() }
                .drawBehind {
                    if (isSelected) {
                        drawRect(
                            color = underline,
                            topLeft = Offset(0f, size.height - 3.dp.toPx()),
                            size = Size(size.width, 3.dp.toPx()),
                        )
                    }
                }
                .padding(vertical = 16.dp),
        color = if (isSelected) CapTheme.colors.onCanvas else CapTheme.colors.onCanvasSecondary,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        style = scopeStyle(isSelected),
    )
}

@Composable
private fun OrganizationScopeItem(
    organizations: List<Organization>,
    activeOrganization: Organization?,
    currentOrganizationId: String?,
    isSwitchingOrganization: Boolean,
    onSwitchOrganization: (Organization) -> Unit,
    modifier: Modifier = Modifier,
) {
    var isOpen by remember { mutableStateOf(false) }
    val label = stringResource(R.string.organization_chip_label, activeOrganization?.name.orEmpty())
    Box(modifier, contentAlignment = Alignment.CenterEnd) {
        Row(
            modifier =
                Modifier.defaultMinSize(minHeight = CapTheme.touchTarget)
                    .clickable(
                        enabled = !isSwitchingOrganization,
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
                    modifier = Modifier.weight(1f, fill = false),
                    color = CapTheme.colors.link,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    style = CapType.control,
                )
                Icon(
                    painter = painterResource(CapIcons.ChevronDown),
                    contentDescription = null,
                    modifier = Modifier.padding(start = 6.dp).size(16.dp),
                    tint = CapTheme.colors.link,
                )
            }
        }
        if (isOpen) {
            LibrarySheet(
                title = stringResource(R.string.organization_switch_title),
                closeLabel = stringResource(R.string.library_done),
                onDismiss = { isOpen = false },
            ) {
                Column(Modifier.selectableGroup()) {
                    organizations.forEach { organization ->
                        CapRadioRow(
                            title = organization.name,
                            selected = organization.id == currentOrganizationId,
                            onClick = {
                                isOpen = false
                                onSwitchOrganization(organization)
                            },
                            modifier = Modifier.heightIn(min = 58.dp),
                        )
                    }
                }
            }
        }
    }
}
