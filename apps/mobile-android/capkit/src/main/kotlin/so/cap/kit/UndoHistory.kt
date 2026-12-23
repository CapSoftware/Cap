package so.cap.kit

class UndoHistory<T>
private constructor(
    val current: T,
    private val undoStack: List<T>,
    private val redoStack: List<T>,
) {
    constructor(initial: T) : this(initial, emptyList(), emptyList())

    val canUndo: Boolean
        get() = undoStack.isNotEmpty()

    val canRedo: Boolean
        get() = redoStack.isNotEmpty()

    val previous: T?
        get() = undoStack.lastOrNull()

    val next: T?
        get() = redoStack.lastOrNull()

    fun applying(next: T): UndoHistory<T> =
        if (next == current) this
        else UndoHistory(next, (undoStack + current).takeLast(LIMIT), emptyList())

    fun mapping(transform: (T) -> T): UndoHistory<T> =
        UndoHistory(transform(current), undoStack.map(transform), redoStack.map(transform))

    fun undone(): UndoHistory<T>? {
        val previous = undoStack.lastOrNull() ?: return null
        return UndoHistory(previous, undoStack.dropLast(1), redoStack + current)
    }

    fun redone(): UndoHistory<T>? {
        val next = redoStack.lastOrNull() ?: return null
        return UndoHistory(next, undoStack + current, redoStack.dropLast(1))
    }

    private companion object {
        const val LIMIT = 100
    }
}
