package com.duochat.app

import java.io.ByteArrayOutputStream
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** A native crash report has to keep its numbers (fault address, library offsets): text scraping dropped them. */
class TombstoneTest {
    private fun varint(v: Long): ByteArray {
        val o = ByteArrayOutputStream(); var x = v
        while (true) { val b = (x and 0x7f).toInt(); x = x ushr 7; if (x == 0L) { o.write(b); break } else o.write(b or 0x80) }
        return o.toByteArray()
    }
    private fun num(field: Int, v: Long) = varint((field.toLong() shl 3)) + varint(v)
    private fun msg(field: Int, body: ByteArray) = varint((field.toLong() shl 3) or 2) + varint(body.size.toLong()) + body
    private fun str(field: Int, s: String) = msg(field, s.toByteArray())

    @Test
    fun `signal, fault address and the crashing thread's frames are decoded`() {
        val signal = num(1, 11) + str(2, "SIGSEGV") + num(3, 1) + str(4, "SEGV_MAPERR") + num(9, 0xdead0000L)
        val frame0 = num(1, 0x2a4c) + str(4, "recvfrom") + num(5, 12) + str(6, "/apex/com.android.runtime/lib64/bionic/libc.so") + str(8, "abcdef0123456789ff")
        val frame1 = num(1, 0x100) + str(6, "/apex/com.android.art/lib64/libopenjdk.so")
        val reg = { n: String, v: Long -> msg(3, str(1, n) + num(2, v)) }
        val crashing = num(1, 77) + str(2, "OkHttp") + reg("pc", 0x7a00) + reg("x0", 5) + msg(6, frame0) + msg(6, frame1)
        val other = num(1, 5) + str(2, "main") + msg(6, num(1, 1) + str(4, "ignored"))
        val tomb = num(6, 77) + msg(11, signal) + msg(14, num(1, 5) + msg(2, other)) + msg(14, num(1, 77) + msg(2, crashing))
        val out = Tombstone.summary(tomb)!!
        assertTrue(out, out.startsWith("signal 11 (SIGSEGV), code 1 (SEGV_MAPERR), fault address 0xdead0000"))
        assertTrue(out, out.contains("crashing thread 77 (OkHttp)"))
        assertTrue(out, out.contains("#00 pc 0x2a4c libc.so (recvfrom+12) [abcdef0123456789]"))
        assertTrue(out, out.contains("#01 pc 0x100 libopenjdk.so"))
        assertTrue(out, out.contains("pc=0x7a00") && !out.contains("x0="))
        assertTrue(out, !out.contains("ignored"))
    }

    @Test
    fun `something that is not a tombstone gives nothing`() {
        assertNull(Tombstone.summary("just some text, not a protobuf".toByteArray()))
        assertNull(Tombstone.summary(ByteArray(0)))
        assertEquals(null, Tombstone.summary(byteArrayOf(0x0a, 0x7f)))
    }
}
