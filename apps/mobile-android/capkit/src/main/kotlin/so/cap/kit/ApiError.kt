package so.cap.kit

import java.io.EOFException
import java.io.IOException
import java.io.InterruptedIOException
import java.net.ConnectException
import java.net.NoRouteToHostException
import java.net.ProtocolException
import java.net.SocketException
import java.net.UnknownHostException
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.serialization.SerializationException

sealed interface CapApiError {
    data object Unauthorized : CapApiError

    data object Forbidden : CapApiError

    data object NotFound : CapApiError

    data object BadRequest : CapApiError

    data object Conflict : CapApiError

    data object PayloadTooLarge : CapApiError

    data object RateLimited : CapApiError

    data class Server(val status: Int) : CapApiError

    data class UnexpectedStatus(val status: Int) : CapApiError

    data object Offline : CapApiError

    data object TimedOut : CapApiError

    data object Cancelled : CapApiError

    data object InvalidResponse : CapApiError

    data class Transport(val detail: String) : CapApiError

    data object MissingSession : CapApiError

    val description: String
        get() =
            when (this) {
                Unauthorized,
                MissingSession -> "Your session expired. Sign in again."
                Forbidden -> "You don't have access to this."
                NotFound -> "This couldn't be found. It may have been deleted or moved."
                BadRequest -> "Cap couldn't accept that. Check the details and try again."
                Conflict -> "This changed somewhere else. Refresh and try again."
                PayloadTooLarge -> "That file is too large."
                RateLimited -> "Too many attempts. Wait a moment and try again."
                is Server -> "Cap is having trouble right now. Try again shortly."
                is UnexpectedStatus -> "Something went wrong. Try again."
                Offline -> "You're offline. Check your connection and try again."
                TimedOut -> "The request timed out. Try again."
                Cancelled -> "The request was cancelled."
                InvalidResponse -> "Cap sent an unexpected response. Update the app or try again."
                is Transport -> "Couldn't reach Cap. Check your connection and try again."
            }

    val isRetryable: Boolean
        get() =
            when (this) {
                Offline,
                TimedOut,
                is Server,
                is Transport,
                RateLimited -> true
                else -> false
            }

    companion object {
        fun from(status: Int): CapApiError? =
            when (status) {
                in 200..299 -> null
                400,
                422 -> BadRequest
                401 -> Unauthorized
                403 -> Forbidden
                404,
                410 -> NotFound
                409 -> Conflict
                413 -> PayloadTooLarge
                429 -> RateLimited
                in 500..599 -> Server(status)
                else -> UnexpectedStatus(status)
            }

        fun from(error: Throwable): CapApiError =
            when {
                error is CapApiException -> error.error
                error is CancellationException -> Cancelled
                error is SerializationException -> InvalidResponse
                error is InterruptedIOException -> TimedOut
                error is UnknownHostException ||
                    error is SocketException ||
                    error.isLostConnection() -> Offline
                error is ProtocolException -> InvalidResponse
                else -> Transport(error.javaClass.simpleName)
            }
    }
}

class CapApiException(val error: CapApiError, cause: Throwable? = null) :
    Exception(error.description, cause)

internal fun Throwable.isLostConnection(): Boolean =
    (this is SocketException && this !is ConnectException && this !is NoRouteToHostException) ||
        this is EOFException ||
        (this is IOException && cause is EOFException)
