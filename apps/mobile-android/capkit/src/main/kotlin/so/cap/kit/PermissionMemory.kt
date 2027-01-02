package so.cap.kit

import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds

/**
 * Android never says whether it will still show a permission's dialog. This is what earlier answers
 * tell us. A dismissed dialog and an "only this time" grant that ran out can both be asked for
 * again, and look the same to the app as a permission that is off for good.
 */
enum class PermissionMemory {
    Fresh,
    Dismissed,
    Denied,
    Blocked;

    fun afterRefusal(
        rationaleBefore: Boolean,
        rationaleAfter: Boolean,
        answeredIn: Duration,
    ): PermissionMemory =
        when {
            rationaleAfter -> Denied
            rationaleBefore || this != Fresh || answeredIn < FASTEST_ANSWER -> Blocked
            else -> Dismissed
        }

    companion object {
        /** Nobody reads and answers a dialog this fast, so Android never showed one. */
        val FASTEST_ANSWER = 400.milliseconds
    }
}
