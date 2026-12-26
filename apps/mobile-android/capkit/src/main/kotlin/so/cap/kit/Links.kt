package so.cap.kit

import java.security.SecureRandom
import java.util.Base64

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

        private val decimal = Regex("""[+-]?([0-9]+\.?[0-9]*|\.[0-9]+)([eE][+-]?[0-9]+)?""")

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

enum class RecorderLaunchMode {
    INSTANT,
    STUDIO,
    SCREENSHOT;

    val pathName: String
        get() = name.lowercase()

    companion object {
        fun parsePath(value: String): RecorderLaunchMode? = entries.firstOrNull {
            it.pathName == value
        }
    }
}

sealed interface DeepLink {
    data class Share(val target: ShareTarget) : DeepLink

    data class AuthCallback(val url: String) : DeepLink

    data object StopScreenRecording : DeepLink

    data class OpenRecorder(val mode: RecorderLaunchMode?, val start: Boolean) : DeepLink

    companion object {
        const val STOP_SCREEN_RECORDING_URL = "cap://record/stop"

        fun recorderUrl(mode: RecorderLaunchMode?, start: Boolean = false): String {
            val modePath = mode?.let { "/" + it.pathName }.orEmpty()
            return "cap://record$modePath" + if (start) "/start" else ""
        }

        private fun parseRecord(parts: UrlParts): DeepLink? {
            if (
                parts.userInfo != null ||
                    parts.port != null ||
                    parts.query != null ||
                    parts.fragment != null
            ) {
                return null
            }
            val segments = parts.pathSegments
            if (segments == listOf("stop")) return DeepLink.StopScreenRecording
            val start = segments.lastOrNull() == "start"
            val modeSegments = if (start) segments.dropLast(1) else segments
            if (modeSegments.size > 1) return null
            val mode = modeSegments.singleOrNull()?.let(RecorderLaunchMode::parsePath)
            if (modeSegments.size == 1 && mode == null) return null
            return DeepLink.OpenRecorder(mode, start)
        }

        fun parse(url: String): DeepLink? {
            val parts = UrlParts.parse(url) ?: return null
            val scheme = parts.scheme?.lowercase() ?: return null
            if (scheme != "cap") {
                val capId = ShareLinkParser.capId(parts) ?: return null
                return Share(ShareTarget.from(capId, parts.queryItems))
            }
            return when (parts.host?.lowercase()) {
                "auth" -> AuthCallback(url)
                "record" -> parseRecord(parts)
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

    fun capIdFromUserInput(input: String): CapId? = targetFromUserInput(input)?.id

    fun targetFromUserInput(input: String): ShareTarget? {
        val trimmed = input.trim()
        if ('/' !in trimmed) return CapId.parse(trimmed)?.let { ShareTarget(it) }
        val parts = UrlParts.parse(trimmed) ?: return null
        val url = if (parts.scheme == null) "https://$trimmed" else trimmed
        return (DeepLink.parse(url) as? DeepLink.Share)?.target
    }
}

sealed class AuthCallbackError(message: String) : Exception(message) {
    class Provider(val detail: String) : AuthCallbackError(detail)

    class InvalidCallback : AuthCallbackError("Sign in did not return a Cap session. Try again.")
}

object AuthCallback {
    const val SCHEME = "cap"
    const val REDIRECT_URI = "cap://auth"

    fun session(url: String): ApiKeySession {
        val parts = UrlParts.parse(url)
        if (
            parts == null ||
                parts.scheme?.lowercase() != SCHEME ||
                parts.host?.lowercase() != "auth" ||
                parts.userInfo != null ||
                parts.port != null ||
                (parts.path.isNotEmpty() && parts.path != "/")
        ) {
            throw AuthCallbackError.InvalidCallback()
        }

        val items = parts.queryItems
        fun value(name: String) = items.singleOrNull { it.first == name }?.second?.trim()

        val message = value("error_description")
        if (!message.isNullOrEmpty()) {
            val end =
                message.offsetByCodePoints(0, minOf(200, message.codePointCount(0, message.length)))
            throw AuthCallbackError.Provider(message.substring(0, end))
        }
        val apiKey = value("api_key")
        val userId = value("user_id")
        if (
            apiKey == null ||
                !ApiKeyValidator.isPlausible(apiKey) ||
                userId == null ||
                CapId.parse(userId) == null
        ) {
            throw AuthCallbackError.InvalidCallback()
        }
        return ApiKeySession(apiKey = apiKey, userId = userId)
    }

    fun state(url: String): String? =
        UrlParts.parse(url)?.queryItems?.singleOrNull { it.first == "state" }?.second

    fun newState(): String {
        val bytes = ByteArray(STATE_BYTES).also(SecureRandom()::nextBytes)
        return Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)
    }

    private const val STATE_BYTES = 24
}

object ApiKeyValidator {
    fun isPlausible(key: String): Boolean =
        key.length in 16..512 && key.all { it.code in 0x21..0x7E }
}

object EmailValidator {
    fun normalize(email: String): String = email.trim().lowercase()

    fun isValid(email: String): Boolean {
        val value = normalize(email)
        if (value.toByteArray().size > 254 || value.any { it.isWhitespace() }) return false
        val parts = value.split('@')
        if (parts.size != 2 || parts[0].isEmpty()) return false
        if (parts[0].codePointCount(0, parts[0].length) > 64) return false
        val labels = parts[1].split('.')
        return labels.size >= 2 &&
            labels.all { it.isNotEmpty() && !it.startsWith('-') && !it.endsWith('-') }
    }
}

object VerificationCode {
    const val LENGTH = 6

    private val STANDALONE = Regex("(?<![0-9])[0-9]{3}[ -]?[0-9]{3}(?![0-9])")

    fun sanitize(input: String): String = input.filter { it in '0'..'9' }.take(LENGTH)

    /**
     * The code inside pasted text, such as a whole email, or the plain digits when there is none.
     */
    fun find(input: String): String =
        STANDALONE.find(input)?.value?.let(::sanitize) ?: sanitize(input)

    fun isComplete(code: String): Boolean = code.length == LENGTH && code.all { it in '0'..'9' }
}
