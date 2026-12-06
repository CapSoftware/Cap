package so.cap.mobile

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.Density
import java.time.Instant
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.kit.CapSummary
import so.cap.kit.MemberRole
import so.cap.kit.Organization
import so.cap.kit.Space
import so.cap.kit.SpaceKind
import so.cap.kit.SpacePrivacy
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.home.CapRow
import so.cap.mobile.features.home.ScopeBarContent

class HomeLayoutTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    private val capOrganization = Organization("org_cap", "Cap", null, MemberRole.OWNER)
    private val otherOrganization = Organization("org_other", "Other", null, MemberRole.MEMBER)

    private fun space(index: Int) =
        Space(
            id = "space_$index",
            name = "Overflow space $index",
            iconUrl = null,
            kind = SpaceKind.SPACE,
            privacy = SpacePrivacy.PUBLIC,
            role = MemberRole.MEMBER,
            canManage = true,
            hasPassword = false,
        )

    @Test
    fun theSelectedSpaceIsScrolledIntoView() {
        val spaces = (1..8).map(::space)
        compose.setContent {
            CapTheme {
                ScopeBarContent(
                    organizations = listOf(capOrganization, otherOrganization),
                    activeOrganization = capOrganization,
                    currentOrganizationId = capOrganization.id,
                    isSwitchingOrganization = false,
                    spaces = spaces,
                    selected = LibraryScope.Space("space_8"),
                    onSelect = {},
                    onSwitchOrganization = {},
                )
            }
        }

        compose.onNode(hasText("Overflow space 8")).assertIsDisplayed().assertIsSelected()
    }

    @Test
    fun scopeAndCapRowsGrowWithLargerText() {
        val cap =
            CapSummary(
                id = "cap_large_text",
                shareUrl = "https://cap.so/s/cap_large_text",
                title = "A Cap with large text",
                createdAt = Instant.parse("2026-10-29T14:00:00.000Z"),
                updatedAt = Instant.parse("2026-10-29T14:00:00.000Z"),
                ownerId = "user_richie",
                ownerName = "Richie",
                durationSeconds = 61.0,
                thumbnailUrl = null,
                thumbnailCacheKey = null,
                folderId = null,
                isPublic = true,
                isProtected = false,
                viewCount = 3,
                commentCount = 1,
                reactionCount = 0,
                upload = null,
                ownedByCurrentUser = true,
            )
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, fontScale = 2f)
            ) {
                CapTheme {
                    Column {
                        ScopeBarContent(
                            organizations = listOf(capOrganization),
                            activeOrganization = capOrganization,
                            currentOrganizationId = capOrganization.id,
                            isSwitchingOrganization = false,
                            spaces = listOf(space(1)),
                            selected = LibraryScope.Personal,
                            onSelect = {},
                            onSwitchOrganization = {},
                            modifier = Modifier.testTag("scope-bar"),
                        )
                        CapRow(
                            cap = cap,
                            userId = "user_richie",
                            onClick = {},
                            onAction = {},
                            modifier = Modifier.testTag("cap-row"),
                        )
                    }
                }
            }
        }

        val density = compose.activity.resources.displayMetrics.density
        val scopeHeight = compose.onNodeWithTag("scope-bar").fetchSemanticsNode().size.height
        val rowHeight = compose.onNodeWithTag("cap-row").fetchSemanticsNode().size.height
        assertTrue(
            "scope bar height $scopeHeight did not grow beyond 45dp",
            scopeHeight > 45 * density + 1,
        )
        assertTrue(
            "cap row height $rowHeight did not grow beyond 80dp",
            rowHeight > 80 * density + 1,
        )
    }
}
