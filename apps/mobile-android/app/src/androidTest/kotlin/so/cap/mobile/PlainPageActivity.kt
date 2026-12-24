package so.cap.mobile

import android.app.Activity
import android.os.Bundle
import android.view.View

internal const val PLAIN_PAGE = "A plain page"
internal const val PLAIN_PAGE_COLOUR = 0xFF286EC8.toInt()

// This runs in the test package's own process, which has neither Cap's classes nor Kotlin's.
class PlainPageActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val page = View(this)
        page.setBackgroundColor(PLAIN_PAGE_COLOUR)
        page.contentDescription = PLAIN_PAGE
        setContentView(page)
    }
}
