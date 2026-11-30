package so.cap.kit

@JvmInline
value class CapId private constructor(val rawValue: String) {
    override fun toString(): String = rawValue

    companion object {
        fun parse(value: String): CapId? {
            val trimmed = value.trim()
            if (trimmed.length !in 1..128 || !trimmed.all(::isAllowed)) return null
            return CapId(trimmed)
        }

        private fun isAllowed(character: Char): Boolean =
            character in 'a'..'z' ||
                character in 'A'..'Z' ||
                character in '0'..'9' ||
                character == '-' ||
                character == '_'
    }
}

data class ShareTarget(
    val id: CapId,
    val startTime: Double? = null,
    val commentId: String? = null,
) {
    internal companion object {
        const val MAX_START_TIME = 7.0 * 24 * 60 * 60

        private val decimal = Regex("""[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?""")

        fun from(id: CapId, query: List<Pair<String, String?>>): ShareTarget {
            fun value(name: String) = query.firstOrNull { it.first == name }?.second
            val seconds = value("t")?.takeIf(decimal::matches)?.toDouble()
            return ShareTarget(
                id = id,
                startTime = seconds?.takeIf { it.isFinite() && it > 0 && it <= MAX_START_TIME },
                commentId = (value("comment") ?: value("reply"))?.let(CapId::parse)?.rawValue,
            )
        }
    }
}

sealed interface DeepLink {
    data class Share(val target: ShareTarget) : DeepLink

    data class AuthCallback(val url: String) : DeepLink

    data object StopScreenRecording : DeepLink

    companion object {
        const val STOP_SCREEN_RECORDING_URL = "cap://record/stop"

        fun parse(url: String): DeepLink? {
            val parts = UrlParts.parse(url) ?: return null
            val scheme = parts.scheme?.lowercase() ?: return null
            if (scheme != "cap") {
                val capId = ShareLinkParser.capId(parts) ?: return null
                return Share(ShareTarget.from(capId, parts.queryItems))
            }
            return when (parts.host?.lowercase()) {
                "auth" -> AuthCallback(url)
                "record" -> StopScreenRecording.takeIf { parts.pathSegments == listOf("stop") }
                "s" ->
                    parts.pathSegments.singleOrNull()?.let(CapId::parse)?.let {
                        Share(ShareTarget.from(it, parts.queryItems))
                    }
                else -> null
            }
        }
    }
}

object ShareLinkParser {
    internal fun capId(parts: UrlParts): CapId? {
        if (parts.scheme?.lowercase() != "https" || parts.host == null || parts.userInfo != null) {
            return null
        }
        val segments = parts.pathSegments
        if (segments.size != 2 || segments[0] != "s") return null
        return CapId.parse(segments[1])
    }

    fun capIdFromUserInput(input: String): CapId? {
        val trimmed = input.trim()
        if (trimmed.isEmpty()) return null
        if (UrlParts.parse(trimmed)?.scheme != null) {
            return (DeepLink.parse(trimmed) as? DeepLink.Share)?.target?.id
        }
        if ('/' in trimmed) return UrlParts.parse("https://$trimmed")?.let(::capId)
        return CapId.parse(trimmed)
    }
}
