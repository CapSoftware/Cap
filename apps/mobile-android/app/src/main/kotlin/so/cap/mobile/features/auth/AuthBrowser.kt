package so.cap.mobile.features.auth

private val CHROME_CHANNELS =
    listOf("com.android.chrome", "com.chrome.beta", "com.chrome.dev", "com.chrome.canary")

fun authTabBrowser(
    defaultBrowser: String?,
    customTabsBrowsers: List<String>,
    supportsAuthTab: (String) -> Boolean,
): String? {
    if (defaultBrowser != null && supportsAuthTab(defaultBrowser)) return defaultBrowser
    return customTabsBrowsers
        .sortedBy { browser ->
            CHROME_CHANNELS.indexOf(browser).takeIf { it >= 0 } ?: CHROME_CHANNELS.size
        }
        .firstOrNull(supportsAuthTab)
}
