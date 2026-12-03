package com.duochat.app.diagnostics

import java.io.OutputStream
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

enum class PhoneRole { SOLO, HOST, GUEST }
enum class Outcome(val wire: Char) { SKIPPED('s'), PASSED('p'), FAILED('f'), TIMED_OUT('t') }

// Append only within protocol v1. No arbitrary strings, identifiers, message metadata or logs cross the wire.
enum class Check {
    ENGINE_PROBE, IDENTITY, STORAGE, CLOCK, OUTBOX,
    PAIR_HANDSHAKE, SEND_TEXT, SEND_IMAGE, SEND_VOICE, SEND_FILE,
    RECEIVE_TEXT, RECEIVE_IMAGE, RECEIVE_VOICE, RECEIVE_FILE, PAIR_REPORT
}
data class Step(val outcome: Outcome, val millis: Long = 0) {
    init { require(millis in 0..300_000) }
}
data class PhoneReport(val build: Int, val sdk: Int, val steps: Map<Check, Step>) {
    val failures get() = steps.values.count { it.outcome == Outcome.FAILED || it.outcome == Outcome.TIMED_OUT }

    fun encode(): String = listOf(build, sdk).joinToString(":") + ":" + Check.entries.joinToString(",") {
        val step = steps[it] ?: Step(Outcome.SKIPPED)
        "${step.outcome.wire}${step.millis}"
    }

    fun json(): String = buildString {
        append("{\"build\":$build,\"android_sdk\":$sdk,\"checks\":[")
        append(Check.entries.joinToString(",") {
            val step = steps[it] ?: Step(Outcome.SKIPPED)
            """{"check":"${it.name}","result":"${step.outcome.name}","duration_ms":${step.millis}}"""
        })
        append("]}\n")
    }

    companion object {
        fun decode(raw: String): PhoneReport? {
            if (raw.length > 180) return null
            val parts = raw.split(':')
            if (parts.size != 3) return null
            val build = parts[0].toIntOrNull()?.takeIf { it > 0 } ?: return null
            val sdk = parts[1].toIntOrNull()?.takeIf { it in 1..999 } ?: return null
            val tokens = parts[2].split(',')
            if (tokens.size != Check.entries.size) return null
            val steps = Check.entries.zip(tokens).associate { (check, token) ->
                val outcome = Outcome.entries.firstOrNull { it.wire == token.firstOrNull() } ?: return null
                val elapsed = token.drop(1).toLongOrNull()?.takeIf { it in 0..300_000 } ?: return null
                check to Step(outcome, elapsed)
            }
            return PhoneReport(build, sdk, steps)
        }
    }
}

data class DiagnosticRun(val role: PhoneRole, val local: PhoneReport, val peer: PhoneReport?) {
    fun writeZip(destination: OutputStream) {
        ZipOutputStream(destination).use { zip ->
            fun entry(name: String, body: String) {
                zip.putNextEntry(ZipEntry(name).apply { time = 0L })
                zip.write(body.toByteArray(Charsets.UTF_8))
                zip.closeEntry()
            }
            entry("summary.json", """{"schema":1,"mode":"${role.name}","peer_report_received":${peer != null}}""" + "\n")
            entry("this-phone.json", local.json())
            peer?.let { entry("other-phone.json", it.json()) }
        }
    }
}
