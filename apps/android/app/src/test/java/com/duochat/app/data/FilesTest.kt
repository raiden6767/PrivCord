package com.duochat.app.data

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

private fun bytesOf(n: Int) = ByteArray(n) { ((it * 31 + 7) and 0xff).toByte() }

private fun assemble(bytes: ByteArray, tamper: ((FileChunk, Int) -> FileChunk)? = null): AssembleResult {
    val offer = FileOffer.create("file-1", null, "a.bin", "application/octet-stream", bytes, 1L, null)
    val rx = FileAssembler()
    assertNull(rx.begin(FileOffer.parse(JSONObject(offer.toJson().toString()))!!))
    var last: AssembleResult = AssembleResult.More
    for ((i, c) in fileChunks("file-1", bytes).withIndex()) {
        val wire = FileChunk.parse(JSONObject((tamper?.invoke(c, i) ?: c).toJson().toString())) ?: return AssembleResult.Failed(DeclineReason.BAD_FILE)
        last = rx.chunk(wire)
        if (last !is AssembleResult.More) break
    }
    return last
}

class FilesTest {
    @Test
    fun `reassembles files of awkward sizes byte for byte`() {
        for (size in listOf(1, FILE_CHUNK_BYTES - 1, FILE_CHUNK_BYTES, FILE_CHUNK_BYTES + 1, 100_000)) {
            val bytes = bytesOf(size)
            val r = assemble(bytes)
            assertTrue("size $size", r is AssembleResult.Done)
            assertTrue((r as AssembleResult.Done).bytes.contentEquals(bytes))
        }
    }

    @Test
    fun `handles exactly 50 MB and refuses one byte more`() {
        assertTrue(assemble(bytesOf(MAX_FILE_BYTES)) is AssembleResult.Done)
        assertNull(validateFileSize(MAX_FILE_BYTES))
        assertEquals("Files can be at most 50.0 MB.", validateFileSize(MAX_FILE_BYTES + 1))
        assertEquals("That file is empty.", validateFileSize(0))
        assertTrue(runCatching { FileOffer.create("m", null, "x", "a/b", bytesOf(MAX_FILE_BYTES + 1), 1L, null) }.isFailure)
        val big = JSONObject().put("v", 1).put("kind", "file_offer").put("messageId", "big").put("name", "x").put("mime", "a/b")
            .put("size", MAX_FILE_BYTES + 1).put("sha256", "a".repeat(43)).put("clientCreatedAt", 1)
        assertEquals(DeclineReason.TOO_LARGE, FileAssembler().begin(FileOffer.parse(big)!!))
    }

    @Test
    fun `rejects corrupted skipped and short chunks`() {
        val bytes = bytesOf(FILE_CHUNK_BYTES * 3 + 10)
        val flipped = assemble(bytes) { c, i -> if (i == 1) c.copy(data = (if (c.data[0] == 'A') "B" else "A") + c.data.drop(1)) else c }
        assertTrue(flipped is AssembleResult.Failed)
        assertTrue(assemble(bytes) { c, i -> if (i == 1) c.copy(index = 2) else c } is AssembleResult.Failed)
        assertTrue(assemble(bytes) { c, i -> if (i == 0) c.copy(data = c.data.take(20)) else c } is AssembleResult.Failed)
    }

    @Test
    fun `a third simultaneous incoming transfer is refused and stray chunks are ignored`() {
        val rx = FileAssembler()
        fun offer(id: String) = FileOffer.parse(
            JSONObject().put("v", 1).put("kind", "file_offer").put("messageId", id).put("name", "x").put("mime", "a/b")
                .put("size", 10).put("sha256", "a".repeat(43)).put("clientCreatedAt", 1),
        )!!
        assertNull(rx.begin(offer("a")))
        assertNull(rx.begin(offer("b")))
        assertEquals(DeclineReason.BUSY, rx.begin(offer("c")))
        assertTrue(rx.chunk(FileChunk("zzz", 0, "AAAA")) is AssembleResult.Failed)
    }

    @Test
    fun `cleans names and types that arrive from a stranger`() {
        assertEquals("_.._etc_passwd", sanitizeFileName("../../etc/passwd"))
        assertFalse(sanitizeFileName("C:\\Windows\\evil.exe").contains(Regex("[\\\\/:]")))
        assertEquals("a_b_c.txt", sanitizeFileName("a\u0000b\nc.txt"))
        assertEquals("file", sanitizeFileName("   "))
        val long = sanitizeFileName("x".repeat(500) + ".png")
        assertTrue(long.length <= 120 && long.endsWith(".png"))
        assertEquals("application/octet-stream", sanitizeMime("text/html; charset=utf-8"))
        assertEquals("image/png", sanitizeMime("IMAGE/PNG"))
        assertTrue(isInlineImage("image/png"))
        assertFalse(isInlineImage("image/svg+xml"))
        assertTrue(isInlineVideo("video/mp4"))
        assertTrue(isInlineVideo("VIDEO/WEBM"))
        assertFalse(isInlineVideo("application/pdf"))
        assertFalse(isInlineVideo("image/png"))
    }

    @Test
    fun `replies round trip and malformed ones are rejected`() {
        val original = createOutgoingMessage("alice", "lunch at 12?")
        val ref = makeReplyRef(original)
        assertEquals(ref, ReplyRef.fromJson(JSONObject(ref.toJson().toString())))
        assertNull(ReplyRef.fromJson(JSONObject().put("id", "x")))
        assertEquals(MAX_REPLY_PREVIEW, makeReplyRef(createOutgoingMessage("a", "x".repeat(1000))).preview.length)
        assertNotNull(parseDeclined(declinedFrame("m", DeclineReason.TOO_LARGE)))
        assertNull(parseDeclined(JSONObject().put("kind", "declined").put("messageId", "m").put("reason", "nope")))
    }

    @Test
    fun `camera orientation tags map to the right rotation`() {
        assertEquals(0 to false, exifTransform(1))
        assertEquals(90 to false, exifTransform(6)) // the common portrait photo
        assertEquals(180 to false, exifTransform(3))
        assertEquals(270 to false, exifTransform(8))
        assertEquals(0 to true, exifTransform(2))
        assertEquals(0 to false, exifTransform(0))
        assertEquals(0 to false, exifTransform(99))
    }
}

/** Every assertion compares Kotlin against values the TypeScript code produced (docs/file-vectors.json). */
class FileVectorsTest {
    private val v: JSONObject by lazy {
        val f = listOf("../../../docs/file-vectors.json", "../../docs/file-vectors.json", "docs/file-vectors.json").map(::File).first { it.exists() }
        JSONObject(f.readText(Charsets.UTF_8))
    }

    private val source get() = ByteArray(v.getJSONObject("file").getInt("size")) { ((it * 131 + 17) and 0xff).toByte() }

    @Test
    fun `TypeScript offer and chunks reassemble to the same bytes`() {
        val file = v.getJSONObject("file")
        val offer = FileOffer.parse(file.getJSONObject("offer"))!!
        val rx = FileAssembler()
        assertNull(rx.begin(offer))
        var last: AssembleResult = AssembleResult.More
        val chunks = file.getJSONArray("chunks")
        for (i in 0 until chunks.length()) last = rx.chunk(FileChunk.parse(chunks.getJSONObject(i))!!)
        assertTrue(last is AssembleResult.Done)
        assertTrue((last as AssembleResult.Done).bytes.contentEquals(source))
        assertEquals("group-xyz", offer.groupId)
        assertEquals("quoted text", offer.replyTo!!.preview)
    }

    @Test
    fun `Kotlin produces the same offer and chunks as TypeScript`() {
        val file = v.getJSONObject("file")
        val ts = file.getJSONObject("offer")
        val mine = FileOffer.create(
            ts.getString("messageId"), ts.getString("groupId"), "Report ../final?.pdf", "application/pdf", source,
            ts.getLong("clientCreatedAt"), ReplyRef.fromJson(ts.getJSONObject("replyTo")),
        )
        assertEquals(ts.getString("name"), mine.name)
        assertEquals(ts.getString("sha256"), mine.sha256)
        assertEquals(ts.getInt("size"), mine.size)
        val chunks = file.getJSONArray("chunks")
        val kotlin = fileChunks(ts.getString("messageId"), source).toList()
        assertEquals(chunks.length(), kotlin.size)
        for (i in kotlin.indices) assertEquals(chunks.getJSONObject(i).getString("data"), kotlin[i].data)
    }

    @Test
    fun `name and type cleaning matches TypeScript`() {
        val names = v.getJSONArray("sanitizeNames")
        for (i in 0 until names.length()) assertEquals(names.getJSONArray(i).getString(1), sanitizeFileName(names.getJSONArray(i).getString(0)))
        val mimes = v.getJSONArray("sanitizeMimes")
        for (i in 0 until mimes.length()) assertEquals(mimes.getJSONArray(i).getString(1), sanitizeMime(mimes.getJSONArray(i).getString(0)))
    }

    @Test
    fun `a TypeScript reply frame is understood and its long quote was cut to 120 characters`() {
        val frame = v.getJSONObject("reply").getJSONObject("frame")
        val reply = ReplyRef.fromJson(frame.getJSONObject("replyTo"))!!
        assertEquals(MAX_REPLY_PREVIEW, reply.preview.length)
        assertEquals(v.getJSONObject("reply").getString("preview"), reply.preview)
    }
}

/** Delete, reactions and backups against the TypeScript implementation. */
class SocialVectorsTest {
    private val v: JSONObject by lazy {
        val f = listOf("../../../docs/file-vectors.json", "../../docs/file-vectors.json", "docs/file-vectors.json").map(::File).first { it.exists() }
        JSONObject(f.readText(Charsets.UTF_8))
    }

    @Test
    fun `Kotlin opens a backup made by TypeScript and refuses a wrong passphrase`() {
        val b = v.getJSONObject("backup")
        val data = Backup.open(b.getString("text"), b.getString("passphrase"))!!
        assertEquals("uid-backup", data.getString("uid"))
        assertEquals("hello backup", data.getJSONArray("messages").getString(0))
        assertNull(Backup.open(b.getString("text"), "wrong passphrase!"))
        assertNull(Backup.open("not a backup", b.getString("passphrase")))
        assertNull(Backup.open(b.getString("text").dropLast(6) + "AAAAAA", b.getString("passphrase")))
    }

    @Test
    fun `a Kotlin backup opens in Kotlin and is not readable without the passphrase`() {
        val text = Backup.seal(JSONObject().put("secret", "quick brown fox"), "correct horse battery")
        assertTrue(text.startsWith(Backup.PREFIX))
        assertFalse(text.contains("quick brown"))
        assertEquals("quick brown fox", Backup.open(text, "correct horse battery")!!.getString("secret"))
        assertTrue(runCatching { Backup.seal(JSONObject(), "short") }.isFailure)
    }

    @Test
    fun `TypeScript delete and react frames parse, bad ones do not`() {
        val s = v.getJSONObject("social")
        assertEquals("m-2", parseDelete(s.getJSONObject("del")))
        val r = parseReact(s.getJSONObject("react"))!!
        assertEquals("m-1", r.messageId); assertEquals("👍", r.emoji); assertTrue(r.on)
        assertNull(parseReact(JSONObject(s.getJSONObject("react").toString()).put("emoji", "💣")))
        assertNull(parseDelete(JSONObject().put("v", 1).put("kind", "delete").put("messageId", "")))
        assertEquals("m-1", parseReact(reactFrame("m-1", "❤️", false))!!.messageId)
    }

    @Test
    fun `reaction chips and lifetimes match the TypeScript results`() {
        val chips = v.getJSONObject("social").getJSONArray("chips")
        val mine = summarizeReactions(mapOf("a" to "👍", "b" to "👍", "me" to "❤️"), "me")
        assertEquals(chips.length(), mine.size)
        for (i in mine.indices) {
            assertEquals(chips.getJSONObject(i).getString("emoji"), mine[i].emoji)
            assertEquals(chips.getJSONObject(i).getInt("count"), mine[i].count)
            assertEquals(chips.getJSONObject(i).getBoolean("mine"), mine[i].mine)
        }
        assertTrue(isInlineAudio("audio/webm;codecs=opus")); assertFalse(isInlineAudio("video/mp4"))
    }
}

/** The relay setup line made by TypeScript opens in Kotlin; junk does not. */
class TurnShareTest {
    @Test
    fun `parses the TypeScript string and rejects junk`() {
        val f = listOf("../../../docs/file-vectors.json", "../../docs/file-vectors.json", "docs/file-vectors.json").map { java.io.File(it) }.first { it.exists() }
        val line = JSONObject(f.readText()).getString("turnShare")
        val t = TurnShare.parse(line)!!
        assertEquals(listOf("turn:relay.example.org:3478", "turns:relay.example.org:5349?transport=tcp"), t.urls)
        assertEquals("friend", t.username)
        assertEquals("pä\$\$ w0rd", t.credential)
        assertNull(TurnShare.parse("hello"))
        assertNull(TurnShare.parse(TurnShare.PREFIX + "!!!"))
        assertNull(TurnShare.parse(TurnShare.PREFIX + "x".repeat(3000)))
    }
}

class ReadCappedTest {
    private fun read(n: Int, hint: Long, limit: Long) = readCapped(java.io.ByteArrayInputStream(bytesOf(n)), hint, limit)

    @Test fun `a right size is read whole`() = assertEquals(1000, read(1000, 1000, 5000)!!.size)

    @Test fun `a size that is too small does not cut the file`() {
        val got = read(3000, 100, 5000)!!
        assertEquals(3000, got.size)
        assertTrue(got.contentEquals(bytesOf(3000)))
    }

    @Test fun `a size that is too big does not pad the file`() = assertEquals(10, read(10, 4000, 5000)!!.size)

    @Test fun `no size at all still reads everything`() = assertEquals(200_000, read(200_000, -1, 1_000_000)!!.size)

    @Test fun `a file of exactly the limit fits and one byte more does not`() {
        assertEquals(5000, read(5000, -1, 5000)!!.size)
        assertNull(read(5001, -1, 5000))
        assertNull(read(5001, 5000, 5000))
    }

    @Test fun `an empty file is empty`() = assertEquals(0, read(0, 0, 5000)!!.size)
}
