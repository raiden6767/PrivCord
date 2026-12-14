package com.duochat.app.data

private fun isEmojiBase(cp: Int) =
    cp in 0x1F000..0x1FAFF || cp in 0x2600..0x27BF || cp in 0x2300..0x23FF || cp in 0x2B00..0x2BFF ||
        cp == 0xA9 || cp == 0xAE || cp == 0x203C || cp == 0x2049 || cp == 0x2122 || cp == 0x2139 ||
        cp in 0x2194..0x21AA || cp == 0x3030 || cp == 0x303D || cp == 0x3297 || cp == 0x3299

private fun isRegional(cp: Int) = cp in 0x1F1E6..0x1F1FF

/**
 * How many emoji a message is made of when it is nothing else (1 to 3), else 0: such a message is drawn large without a
 * bubble. A skin tone, a joined family or a flag counts once.
 */
internal fun emojiOnlyCount(text: String): Int {
    val cps = text.trim().codePoints().toArray()
    var i = 0
    var units = 0
    while (i < cps.size) {
        val cp = cps[i]
        if (!isEmojiBase(cp)) return 0
        units++
        i++
        var flagHalf = isRegional(cp)
        while (i < cps.size) {
            val c = cps[i]
            when {
                c == 0xFE0F || c in 0x1F3FB..0x1F3FF || c in 0xE0020..0xE007F -> i++
                c == 0x200D && i + 1 < cps.size && isEmojiBase(cps[i + 1]) -> i += 2
                flagHalf && isRegional(c) -> { flagHalf = false; i++ }
                else -> break
            }
        }
        if (units > 3) return 0
    }
    return units
}
