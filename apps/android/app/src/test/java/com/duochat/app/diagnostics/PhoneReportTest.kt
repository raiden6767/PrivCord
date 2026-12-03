package com.duochat.app.diagnostics

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.util.zip.ZipInputStream

class PhoneReportTest {
    private val a = PhoneReport(72, 36, mapOf(Check.SEND_VOICE to Step(Outcome.PASSED, 123)))
    private val b = PhoneReport(72, 35, mapOf(Check.RECEIVE_VOICE to Step(Outcome.TIMED_OUT, 40_000)))

    @Test fun wireRoundTripKeepsResultsAndLabelsMissingChecksSkipped() {
        val decoded = requireNotNull(PhoneReport.decode(a.encode()))
        assertEquals(Step(Outcome.PASSED, 123), decoded.steps[Check.SEND_VOICE])
        assertEquals(Step(Outcome.SKIPPED), decoded.steps[Check.PAIR_HANDSHAKE])
        assertEquals(a.encode(), decoded.encode())
    }

    @Test fun malformedAndOversizedPeerReportsAreNotAccepted() {
        assertNull(PhoneReport.decode("72:34:secret invite text"))
        assertNull(PhoneReport.decode(a.encode().replace("p123", "p999999")))
        assertNull(PhoneReport.decode(a.encode() + "x".repeat(300)))
        assertNull(PhoneReport.decode(a.encode().replace("72:", "0:")))
    }

    @Test fun zipContainsOnlyTheTypedResultsFromEachPhone() {
        val zipped = readZip(DiagnosticRun(PhoneRole.HOST, a, b))
        assertEquals(setOf("summary.json", "this-phone.json", "other-phone.json"), zipped.keys)
        assertTrue(zipped.getValue("summary.json").contains("\"peer_report_received\":true"))
        assertTrue(zipped.getValue("other-phone.json").contains("TIMED_OUT"))
        assertFalse(zipped.values.joinToString().contains("messageId"))
    }

    @Test fun partialRunCanBeExportedWithoutPeer() {
        val zipped = readZip(DiagnosticRun(PhoneRole.HOST, a, null))
        assertEquals(setOf("summary.json", "this-phone.json"), zipped.keys)
        assertTrue(zipped.getValue("summary.json").contains("\"peer_report_received\":false"))
    }

    private fun readZip(run: DiagnosticRun): Map<String, String> {
        val out = ByteArrayOutputStream().also(run::writeZip)
        return ZipInputStream(ByteArrayInputStream(out.toByteArray())).use { zip ->
            buildMap {
                while (true) {
                    val entry = zip.nextEntry ?: break
                    put(entry.name, zip.readBytes().toString(Charsets.UTF_8))
                    zip.closeEntry()
                }
            }
        }
    }
}
