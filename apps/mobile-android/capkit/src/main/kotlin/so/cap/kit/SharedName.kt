package so.cap.kit

object SharedName {
    private val generated =
        Regex(
            "^(vid|img|pxl|mvimg|dsc[nf]?|dji|gopr|screenshot|screen[ _-]?recording|screenrecord(er)?|whatsapp (video|image)|signal)[-_ ]*\\d.*$",
            RegexOption.IGNORE_CASE,
        )
    private val identifier = Regex("^[0-9a-f-]{16,}$", RegexOption.IGNORE_CASE)

    fun readable(fileName: String?): String? {
        val name = fileName.orEmpty().trim()
        if (name.none(Char::isLetter)) return null
        if (generated.matches(name) || identifier.matches(name)) return null
        return name.replace('_', ' ')
    }
}
