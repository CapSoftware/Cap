package so.cap.mobile

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Density
import java.time.Instant
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.MemberRole
import so.cap.kit.Organization
import so.cap.kit.Space
import so.cap.kit.SpaceKind
import so.cap.kit.SpacePrivacy
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.home.CapAction
import so.cap.mobile.features.home.CapItemActions
import so.cap.mobile.features.home.CapItemState
import so.cap.mobile.features.home.CapListItem
import so.cap.mobile.features.home.LibraryEntry
import so.cap.mobile.features.home.LibraryPlaces
import so.cap.mobile.features.home.LibraryTitle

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
    fun theTitleNamesTheChosenSpaceAndItsMenuMarksIt() {
        compose.setContent {
            CapTheme {
                LibraryTitle(
                    title = "Overflow space 8",
                    places =
                        LibraryPlaces(
                            spaces = (1..8).map(::space),
                            organizations = listOf(capOrganization, otherOrganization),
                            organizationId = capOrganization.id,
                            selected = LibraryScope.Space("space_8"),
                            isSwitching = false,
                        ),
                )
            }
        }

        compose.onNode(hasText("Overflow space 8") and isHeading()).performClick()
        compose
            .onNode(hasText("Overflow space 8") and !isHeading() and hasClickAction())
            .assertIsSelected()
        compose
            .onNode(hasText("Overflow space 1") and hasClickAction())
            .assertIsDisplayed()
            .assertIsNotSelected()
        compose.onNode(hasText("Other") and hasClickAction()).assertExists()
    }

    @Test
    fun theTitleAndTheCapRowsGrowWithLargerText() {
        val cap =
            CapSummary(
                id = "cap_large_text",
                shareUrl = "https://cap.so/s/cap_large_text",
                title = "A Cap with large text that needs a second line",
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
        val actions =
            object : CapItemActions {
                override fun open(cap: CapSummary) = Unit

                override fun peek(cap: CapSummary) = Unit

                override fun run(action: CapAction, cap: CapSummary) = Unit
            }
        compose.setContent {
            val density = LocalDensity.current.density
            CapTheme {
                Column {
                    listOf(1f, 2f).forEach { scale ->
                        CompositionLocalProvider(LocalDensity provides Density(density, scale)) {
                            Box(Modifier.testTag("title-$scale")) {
                                LibraryTitle("My Caps", detail = "24 Caps")
                            }
                            CapListItem(
                                entry =
                                    LibraryEntry(
                                        checkNotNull(CapId.parse(cap.id)),
                                        cap,
                                        "14:00",
                                        isWide = false,
                                    ),
                                state = CapItemState(owned = true),
                                pixels = 320,
                                actions = actions,
                                modifier = Modifier.testTag("cap-$scale"),
                            )
                        }
                    }
                }
            }
        }

        listOf("title", "cap").forEach { part ->
            val small = compose.onNodeWithTag("$part-1.0").fetchSemanticsNode().size.height
            val large = compose.onNodeWithTag("$part-2.0").fetchSemanticsNode().size.height
            assertTrue("$part grew from $small to $large", large > small)
        }
    }
}
