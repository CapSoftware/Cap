package so.cap.mobile

import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import so.cap.kit.ApiKeyValidator
import so.cap.kit.CapEnvironment
import so.cap.kit.CapId
import so.cap.kit.CredentialSnapshot

object LaunchArguments {
    const val API_BASE_URL = "capApiBaseUrl"
    const val DEBUG_SESSION = "capDebugSession"
    const val REMEMBER = "capRememberApi"

    fun session(argument: String, environment: CapEnvironment): CredentialSnapshot? {
        val host = environment.baseUrl.toHttpUrlOrNull()?.host ?: return null
        if (!CapEnvironment.isLocalDevelopmentHost(host)) return null
        val parts = argument.split(':', limit = 2)
        if (parts.size != 2) return null
        val (apiKey, userId) = parts
        if (!ApiKeyValidator.isPlausible(apiKey) || CapId.parse(userId) == null) return null
        return CredentialSnapshot(apiKey, userId)
    }
}
