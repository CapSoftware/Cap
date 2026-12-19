package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PastedLinkTest {
    private val id = checkNotNull(CapId.parse("demo"))

    @Test
    fun aPastedShareLinkKeepsItsTimeAndComment() {
        assertEquals(
            ShareTarget(id, 8.0, "c_1"),
            ShareLinkParser.targetFromUserInput(" https://cap.so/s/demo?t=8&comment=c_1 "),
        )
    }

    @Test
    fun linksWithoutASchemeAndAppLinksKeepTheirReplies() {
        for (url in listOf("videos.example.com/s/demo", "cap://s/demo")) {
            assertEquals(
                ShareTarget(id, 8.5, "r_2"),
                ShareLinkParser.targetFromUserInput("$url?reply=r_2&t=8%2E5"),
            )
        }
    }

    @Test
    fun invalidTimesDoNotClearAValidComment() {
        for (time in listOf("", "-1", "0", "1e309", "604801", "8s", "NaN", "\u0663")) {
            assertEquals(
                time,
                ShareTarget(id, commentId = "c_1"),
                ShareLinkParser.targetFromUserInput("cap.so/s/demo?t=$time&comment=c_1"),
            )
        }
    }

    @Test
    fun bareIdsStillOpenButUnrelatedLinksDoNot() {
        assertEquals(ShareTarget(id), ShareLinkParser.targetFromUserInput("  demo  "))
        for (input in
            listOf("", "not a link", "cap://auth", "cap://record", "http://cap.so/s/demo")) {
            assertNull(input, ShareLinkParser.targetFromUserInput(input))
        }
    }
}
