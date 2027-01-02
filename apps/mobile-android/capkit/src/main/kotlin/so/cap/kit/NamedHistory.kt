package so.cap.kit

class NamedHistory<T, N>
private constructor(
    val current: T,
    private val done: List<Pair<T, N>>,
    private val undone: List<Pair<T, N>>,
) {
    constructor(initial: T) : this(initial, emptyList(), emptyList())

    val undoName: N?
        get() = done.lastOrNull()?.second

    val redoName: N?
        get() = undone.lastOrNull()?.second

    fun applying(next: T, name: N): NamedHistory<T, N> =
        if (next == current) this
        else NamedHistory(next, (done + (current to name)).takeLast(LIMIT), emptyList())

    fun undone(): NamedHistory<T, N>? {
        val (previous, name) = done.lastOrNull() ?: return null
        return NamedHistory(previous, done.dropLast(1), undone + (current to name))
    }

    fun redone(): NamedHistory<T, N>? {
        val (next, name) = undone.lastOrNull() ?: return null
        return NamedHistory(next, done + (current to name), undone.dropLast(1))
    }

    private companion object {
        const val LIMIT = 100
    }
}
