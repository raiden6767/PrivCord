package com.duochat.app

/**
 * A readable summary of the native crash report Android keeps for the last run (a protobuf "tombstone", field numbers from
 * AOSP's tombstone.proto): the signal, the address it faulted on, and the crashing thread's top frames with the offset
 * inside each library. Scraping the text out of it loses every number, which is what a native crash needs to be traced.
 * Holds no chat content: only signal, library and function names, and addresses.
 */
internal object Tombstone {
    private const val MAX_FRAMES = 14

    /** The summary, or null when [bytes] is not a tombstone (nothing with a signal in it). */
    fun summary(bytes: ByteArray): String? = runCatching { build(bytes) }.getOrNull()

    private fun build(b: ByteArray): String? {
        var tid = -1L
        var signal: Pair<Int, Int>? = null
        val causes = ArrayList<String>()
        val threads = ArrayList<Triple<Long, Int, Int>>() // id, from, to of the Thread message
        walk(b, 0, b.size) { num, _, value, from, to ->
            when (num) {
                6 -> tid = value
                11 -> signal = from to to
                13 -> walk(b, from, to) { n, _, _, f, t -> if (n == 1) causes += text(b, f, t) }
                14 -> {
                    var key = -1L
                    var range: Pair<Int, Int>? = null
                    walk(b, from, to) { n, _, v, f, t -> if (n == 1) key = v else if (n == 2) range = f to t }
                    range?.let { threads += Triple(key, it.first, it.second) }
                }
            }
        }
        val (sf, st) = signal ?: return null
        val out = StringBuilder()
        var number = 0L; var name = ""; var code = 0L; var codeName = ""; var fault: Long? = null
        walk(b, sf, st) { n, _, v, f, t ->
            when (n) { 1 -> number = v; 2 -> name = text(b, f, t); 3 -> code = v; 4 -> codeName = text(b, f, t); 9 -> fault = v }
        }
        out.append("signal $number ($name), code $code ($codeName)")
        fault?.let { out.append(", fault address 0x").append(it.toULong().toString(16)) }
        out.append('\n')
        causes.forEach { out.append("cause: ").append(it).append('\n') }
        val crashed = threads.firstOrNull { it.first == tid } ?: return out.toString()
        var threadName = ""
        val frames = ArrayList<String>()
        val registers = ArrayList<String>()
        walk(b, crashed.second, crashed.third) { n, _, _, f, t ->
            when (n) {
                2 -> threadName = text(b, f, t)
                3 -> {
                    var reg = ""; var value = 0L
                    walk(b, f, t) { rn, _, rv, rf, rt -> if (rn == 1) reg = text(b, rf, rt) else if (rn == 2) value = rv }
                    if (reg in setOf("pc", "sp", "lr")) registers += "$reg=0x${value.toULong().toString(16)}"
                }
                6 -> if (frames.size < MAX_FRAMES) frames += frame(b, f, t, frames.size)
            }
        }
        out.append("crashing thread $tid ($threadName)\n")
        frames.forEach { out.append(it).append('\n') }
        if (registers.isNotEmpty()) out.append(registers.joinToString(" ")).append('\n')
        return out.toString()
    }

    private fun frame(b: ByteArray, from: Int, to: Int, index: Int): String {
        var relPc = 0L; var function = ""; var offset = 0L; var file = ""; var buildId = ""
        walk(b, from, to) { n, _, v, f, t ->
            when (n) { 1 -> relPc = v; 4 -> function = text(b, f, t); 5 -> offset = v; 6 -> file = text(b, f, t); 8 -> buildId = text(b, f, t) }
        }
        val where = file.substringAfterLast('/').ifEmpty { "?" }
        val fn = if (function.isNotEmpty()) " ($function+$offset)" else ""
        val id = if (buildId.isNotEmpty()) " [${buildId.take(16)}]" else ""
        return "  #%02d pc 0x%x %s%s%s".format(index, relPc, where, fn, id)
    }

    private fun text(b: ByteArray, from: Int, to: Int) = String(b, from, to - from, Charsets.UTF_8)

    /** Calls [each] for every field in b[from, to): its number, wire type, the value of a number field, or the range of a bytes field. */
    private fun walk(b: ByteArray, from: Int, to: Int, each: (num: Int, wire: Int, value: Long, from: Int, to: Int) -> Unit) {
        var p = from
        fun varint(): Long {
            var r = 0L; var shift = 0
            while (true) {
                check(p < to && shift < 64)
                val x = b[p++].toInt()
                r = r or ((x and 0x7f).toLong() shl shift)
                if (x and 0x80 == 0) return r
                shift += 7
            }
        }
        while (p < to) {
            val tag = varint()
            val num = (tag ushr 3).toInt()
            when (val wire = (tag and 7).toInt()) {
                0 -> each(num, wire, varint(), 0, 0)
                1 -> { check(p + 8 <= to); var v = 0L; for (i in 7 downTo 0) v = (v shl 8) or (b[p + i].toLong() and 0xff); p += 8; each(num, wire, v, 0, 0) }
                2 -> { val len = varint().toInt(); check(len >= 0 && p + len <= to); each(num, wire, 0, p, p + len); p += len }
                5 -> { check(p + 4 <= to); var v = 0L; for (i in 3 downTo 0) v = (v shl 8) or (b[p + i].toLong() and 0xff); p += 4; each(num, wire, v, 0, 0) }
                else -> error("bad wire type $wire")
            }
        }
    }
}
