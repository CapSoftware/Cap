package so.cap.kit

import java.io.ByteArrayOutputStream

@JvmInline
value class CapEnvironment private constructor(val baseUrl: String) {
    fun url(path: String): String = "$baseUrl/$path"

    fun isSameOrigin(url: String): Boolean {
        val other = UrlParts.parse(url) ?: return false
        val base = UrlParts.parse(baseUrl) ?: return false
        val scheme = other.scheme?.lowercase()
        return scheme == base.scheme &&
            other.host?.lowercase() == base.host &&
            (other.port ?: defaultPort(scheme)) == (base.port ?: defaultPort(base.scheme))
    }

    fun shareUrl(capId: CapId): String = "$baseUrl/s/${capId.rawValue}"

    fun shareUrl(capId: CapId, seconds: Double): String {
        val whole = (if (seconds.isFinite()) seconds else 0.0).toLong()
        return if (whole > 0) "${shareUrl(capId)}?t=$whole" else shareUrl(capId)
    }

    val privacyUrl: String
        get() = url("privacy")

    val termsUrl: String
        get() = url("terms")

    val supportUrl: String
        get() = url("docs")

    val dashboardUrl: String
        get() = url("dashboard")

    val upgradeUrl: String
        get() = url("dashboard/settings/organization/billing")

    companion object {
        val PRODUCTION = CapEnvironment("https://cap.so")

        private val hostPattern = Regex("""[a-z0-9._-]+|\[[0-9a-f:.]+]""")

        fun parse(string: String, allowInsecureLocalhost: Boolean): CapEnvironment? {
            val parts = UrlParts.parse(string.trim()) ?: return null
            val scheme = parts.scheme?.lowercase() ?: return null
            val host = parts.host?.lowercase() ?: return null
            if (!hostPattern.matches(host)) return null
            if (parts.userInfo != null || parts.query != null || parts.fragment != null) return null
            if (parts.path.isNotEmpty() && parts.path != "/") return null
            val allowed =
                when (scheme) {
                    "https" -> true
                    "http" -> allowInsecureLocalhost && isLocalDevelopmentHost(host)
                    else -> false
                }
            if (!allowed) return null
            val port = parts.port?.let { ":$it" }.orEmpty()
            return CapEnvironment("$scheme://$host$port")
        }

        fun isLocalDevelopmentHost(host: String): Boolean {
            if (host == "localhost" || host == "127.0.0.1" || host.endsWith(".local")) return true
            val parts = host.split('.').mapNotNull { it.toIntOrNull() }
            if (parts.size != 4) return false
            return parts[0] == 10 ||
                (parts[0] == 192 && parts[1] == 168) ||
                (parts[0] == 172 && parts[1] in 16..31)
        }

        private fun defaultPort(scheme: String?): Int? =
            when (scheme) {
                "https" -> 443
                "http" -> 80
                else -> null
            }
    }
}

object SafeUrl {
    fun web(string: String?): String? {
        val parts = string?.let(UrlParts::parse) ?: return null
        return if (parts.scheme?.lowercase() == "https" && parts.host != null) string else null
    }

    fun media(string: String?, environment: CapEnvironment): String? {
        val url = string?.let { UrlParts.resolve(it, environment.baseUrl) } ?: return null
        val parts = UrlParts.parse(url) ?: return null
        if (parts.host == null) return null
        return when (parts.scheme?.lowercase()) {
            "https" -> url
            "http" -> url.takeIf(environment::isSameOrigin)
            else -> null
        }
    }
}

internal class UrlParts
private constructor(
    val scheme: String?,
    val userInfo: String?,
    val host: String?,
    val port: Int?,
    val path: String,
    val query: String?,
    val fragment: String?,
) {
    val pathSegments: List<String>
        get() = path.split('/').filter { it.isNotEmpty() }.map(::percentDecode)

    val queryItems: List<Pair<String, String?>>
        get() =
            query
                .orEmpty()
                .split('&')
                .filter { it.isNotEmpty() }
                .map { item ->
                    val name = percentDecode(item.substringBefore('='))
                    name to if ('=' in item) percentDecode(item.substringAfter('=')) else null
                }

    companion object {
        private val pattern =
            Regex(
                """(?:([A-Za-z][A-Za-z0-9+.-]*):)?(?://([^/?#]*))?([^?#]*)(?:\?([^#]*))?(?:#(.*))?""",
                RegexOption.DOT_MATCHES_ALL,
            )

        fun parse(string: String): UrlParts? {
            if (string.any { it.isWhitespace() }) return null
            val groups = pattern.matchEntire(string)?.groups ?: return null
            val authority = groups[2]?.value
            val hostAndPort = authority?.substringAfterLast('@').orEmpty()
            val portSeparator =
                hostAndPort.lastIndexOf(':').takeIf { it > hostAndPort.lastIndexOf(']') }
            val portText = portSeparator?.let { hostAndPort.substring(it + 1) }.orEmpty()
            val port = portText.toIntOrNull()
            if (portText.isNotEmpty() && (port == null || portText.any { it !in '0'..'9' })) {
                return null
            }
            return UrlParts(
                scheme = groups[1]?.value,
                userInfo = authority?.takeIf { '@' in it }?.substringBeforeLast('@'),
                host =
                    hostAndPort.substring(0, portSeparator ?: hostAndPort.length).ifEmpty { null },
                port = port,
                path = groups[3]?.value.orEmpty(),
                query = groups[4]?.value,
                fragment = groups[5]?.value,
            )
        }

        fun resolve(reference: String, baseUrl: String): String? {
            val parts = parse(reference) ?: return null
            return when {
                parts.scheme != null -> reference
                reference.startsWith("//") -> "${baseUrl.substringBefore("//")}$reference"
                reference.startsWith("/") -> "$baseUrl$reference"
                else -> "$baseUrl/$reference"
            }
        }

        private fun percentDecode(value: String): String {
            val bytes = ByteArrayOutputStream()
            var index = 0
            while (index < value.length) {
                val high = value.getOrNull(index + 1)?.digitToIntOrNull(16)
                val low = value.getOrNull(index + 2)?.digitToIntOrNull(16)
                if (value[index] == '%' && high != null && low != null) {
                    bytes.write(high * 16 + low)
                    index += 3
                } else {
                    val end = value.offsetByCodePoints(index, 1)
                    bytes.write(value.substring(index, end).toByteArray())
                    index = end
                }
            }
            return bytes.toString(Charsets.UTF_8.name())
        }
    }
}
