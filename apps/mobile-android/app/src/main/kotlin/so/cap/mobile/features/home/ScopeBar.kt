package so.cap.mobile.features.home

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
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
import so.cap.kit.SpaceKind
import so.cap.kit.SpacePrivacy
import so.cap.mobile.R
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.OrganizationIcon

@Composable
fun ScopeBar(session: SessionModel, modifier: Modifier = Modifier) {
    val organizations = session.bootstrap?.organizations.orEmpty()
    val showsOrganizations = organizations.size > 1
    val spaces = session.spaces
    val selected = session.libraryScope
    val state = rememberLazyListState()
    LaunchedEffect(selected) {
        val chip = selected.spaceId?.let { id -> spaces.indexOfFirst { it.id == id } + 1 } ?: 0
        val target = if (showsOrganizations) chip + 1 else chip
        val layout = snapshotFlow { state.layoutInfo }.first { it.visibleItemsInfo.isNotEmpty() }
        if (layout.visibleItemsInfo.none { it.index == target }) state.scrollToItem(target)
        val width = state.layoutInfo.visibleItemsInfo.firstOrNull { it.index == target }?.size ?: 0
        val centred = (layout.viewportSize.width - width) / 2 - layout.beforeContentPadding
        state.animateScrollToItem(target, scrollOffset = -centred)
    }
    LazyRow(
        modifier = modifier,
        state = state,
        contentPadding = PaddingValues(horizontal = CapTheme.spacing),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (showsOrganizations) {
            item(key = "organization") { OrganizationChip(session, organizations) }
        }
        item(key = "personal") {
            ScopeChip(
                title = stringResource(R.string.home_title_personal),
                isSelected = selected == LibraryScope.Personal,
                onClick = { session.select(LibraryScope.Personal) },
            ) {
                Icon(painterResource(R.drawable.ic_account_circle), contentDescription = null)
            }
        }
        items(spaces, key = { "space:${it.id}" }) { space ->
            val scope = LibraryScope.Space(space.id)
            ScopeChip(
                title = space.name,
                isSelected = selected == scope,
                onClick = { session.select(scope) },
            ) {
                SpaceIcon(space)
            }
        }
    }
}

@Composable
private fun ScopeChip(
    title: String,
    isSelected: Boolean,
    onClick: () -> Unit,
    icon: @Composable () -> Unit,
) {
    Box(
        modifier =
            Modifier.heightIn(min = CHIP_TARGET)
                .selectable(selected = isSelected, role = Role.Tab, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Chip(
            container =
                if (isSelected) {
                    MaterialTheme.colorScheme.primary
                } else {
                    MaterialTheme.colorScheme.surfaceContainer
                },
            content =
                if (isSelected) {
                    MaterialTheme.colorScheme.onPrimary
                } else {
                    MaterialTheme.colorScheme.onSurface
                },
            modifier = Modifier.widthIn(max = 220.dp),
        ) {
            Box(Modifier.size(CHIP_ICON), contentAlignment = Alignment.Center) { icon() }
            ChipTitle(title)
        }
    }
}

@Composable
private fun Chip(
    container: Color,
    content: Color,
    modifier: Modifier = Modifier,
    children: @Composable () -> Unit,
) {
    CompositionLocalProvider(LocalContentColor provides content) {
        Row(
            modifier =
                modifier
                    .clip(CircleShape)
                    .background(container)
                    .heightIn(min = 36.dp)
                    .padding(horizontal = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            children()
        }
    }
}

@Composable
private fun ChipTitle(title: String) {
    Text(
        text = title,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        style = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold),
    )
}

@Composable
private fun SpaceIcon(space: Space) {
    if (space.kind == SpaceKind.ORGANIZATION) {
        Icon(painterResource(R.drawable.ic_domain), contentDescription = null)
    } else if (space.iconUrl != null) {
        OrganizationIcon(name = space.name, iconUrl = space.iconUrl, size = CHIP_ICON)
    } else {
        Icon(
            painterResource(
                if (space.privacy == SpacePrivacy.PUBLIC) R.drawable.ic_group
                else R.drawable.ic_lock
            ),
            contentDescription = null,
        )
    }
}

@Composable
private fun OrganizationChip(session: SessionModel, organizations: List<Organization>) {
    var isOpen by remember { mutableStateOf(false) }
    val active = session.bootstrap?.activeOrganization
    val label = stringResource(R.string.organization_chip_label, active?.name.orEmpty())
    Box(
        modifier =
            Modifier.heightIn(min = CHIP_TARGET)
                .clickable(
                    onClickLabel = stringResource(R.string.organization_switch_action),
                    role = Role.DropdownList,
                    onClick = { isOpen = true },
                ),
        contentAlignment = Alignment.Center,
    ) {
        Chip(
            container = MaterialTheme.colorScheme.surfaceContainer,
            content = MaterialTheme.colorScheme.onSurface,
            modifier =
                Modifier.widthIn(max = 200.dp).clearAndSetSemantics { contentDescription = label },
        ) {
            if (session.isSwitchingOrganization) {
                CircularProgressIndicator(Modifier.size(CHIP_ICON - 4.dp), strokeWidth = 2.dp)
            } else if (active != null) {
                OrganizationIcon(name = active.name, iconUrl = active.iconUrl, size = CHIP_ICON)
            }
            ChipTitle(active?.name ?: stringResource(R.string.organization_fallback))
            Icon(
                painterResource(R.drawable.ic_unfold_more),
                contentDescription = null,
                modifier = Modifier.size(14.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) {
            Text(
                text = stringResource(R.string.organization_switch_title),
                modifier =
                    Modifier.padding(horizontal = 12.dp, vertical = 8.dp).semantics { heading() },
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = CapType.footnote,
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
                                    painterResource(R.drawable.ic_check),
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

private val CHIP_TARGET = 48.dp
private val CHIP_ICON = 20.dp
