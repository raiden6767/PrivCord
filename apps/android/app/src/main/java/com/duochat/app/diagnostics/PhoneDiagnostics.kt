package com.duochat.app.diagnostics

import android.content.Context
import android.os.Build
import android.os.SystemClock
import com.duochat.app.BuildConfig
import com.duochat.app.R
import com.duochat.app.data.ChatMessage
import com.duochat.app.data.MessageType
import com.duochat.app.data.parseSelfTest
import com.duochat.app.engine.ChatEngineApi
import com.duochat.app.rustcore.RustEngineProbe
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.security.SecureRandom

object PhoneDiagnostics {
    private val codePattern = Regex("[A-F0-9]{12}")
    fun validCode(code: String) = codePattern.matches(code)
    fun newCode(): String = ByteArray(6).also(SecureRandom()::nextBytes).joinToString("") { "%02X".format(it.toInt() and 255) }

    suspend fun run(
        context: Context, engine: ChatEngineApi?, role: PhoneRole, peerId: String?, code: String?,
        progress: (Check) -> Unit,
    ): DiagnosticRun {
        val steps = linkedMapOf<Check, Step>()
        fun report() = PhoneReport(BuildConfig.VERSION_CODE, Build.VERSION.SDK_INT, steps.toMap())
        suspend fun record(check: Check, task: suspend () -> Outcome): Outcome {
            progress(check)
            val start = SystemClock.elapsedRealtime()
            val outcome = try {
                task()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                Outcome.FAILED
            }
            steps[check] = Step(outcome, (SystemClock.elapsedRealtime() - start).coerceIn(0, 300_000))
            return outcome
        }
        fun result(ok: Boolean) = if (ok) Outcome.PASSED else Outcome.FAILED
        record(Check.ENGINE_PROBE) { result(withContext(Dispatchers.IO) { RustEngineProbe.run(context) == "ok" }) }
        val localChecks = listOf(Check.IDENTITY, Check.STORAGE, Check.CLOCK, Check.OUTBOX)
        var builtIns: Map<String, Boolean>? = null
        for (check in localChecks) {
            record(check) {
                if (builtIns == null) {
                    builtIns = parseSelfTest(engine?.selfTestJson() ?: "[]").associate { it.name.uppercase() to it.ok }
                }
                builtIns?.get(check.name)?.let { result(it) } ?: Outcome.SKIPPED
            }
        }
        if (role == PhoneRole.SOLO) return DiagnosticRun(role, report(), null)
        if (engine == null || peerId == null || code == null || !validCode(code) ||
            engine.state.value.contacts.none { it.uid == peerId && it.direct }
        ) {
            steps[Check.PAIR_HANDSHAKE] = Step(Outcome.FAILED)
            return DiagnosticRun(role, report(), null)
        }
        // Test frames are ordinary encrypted messages to one explicitly selected friend.
        // Match only incoming messages from that contact, in that DM, with the manually shared run code.
        val marker = "[PrivCord test v1 $code] "
        fun incoming(): List<ChatMessage> = engine.state.value.messages[peerId].orEmpty()
            .filter { it.senderId == peerId && it.conversationId == peerId && !it.deleted }
        suspend fun send(value: String) = withTimeoutOrNull(15_000) { engine.send(peerId, marker + value).isSuccess } == true
        suspend fun <T : Any> waitFor(ms: Long, poll: suspend () -> T?): T? = withTimeoutOrNull(ms) {
            var found = poll()
            while (found == null) {
                delay(400)
                found = poll()
            }
            found
        }
        fun seen(tag: String) = incoming().any { it.type == MessageType.TEXT && it.text == marker + tag }
        val handshake = record(Check.PAIR_HANDSHAKE) {
            val host = role == PhoneRole.HOST
            if (!host && !send("ready")) return@record Outcome.FAILED
            if (waitFor(120_000) { true.takeIf { seen(if (host) "ready" else "start") } } == null) {
                return@record Outcome.TIMED_OUT
            }
            if (host && !send("start")) return@record Outcome.FAILED
            Outcome.PASSED
        }
        if (handshake != Outcome.PASSED) return DiagnosticRun(role, report(), null)

        val media = withContext(Dispatchers.IO) {
            fun raw(id: Int) = context.resources.openRawResource(id).use { it.readBytes() }
            listOf(
                Sample("image.png", "image/png", raw(R.raw.diag_image), Check.SEND_IMAGE, Check.RECEIVE_IMAGE),
                Sample("voice-note.m4a", "audio/mp4", raw(R.raw.diag_voice), Check.SEND_VOICE, Check.RECEIVE_VOICE),
                Sample("file.txt", "text/plain", "PrivCord synthetic attachment v1\n".toByteArray(), Check.SEND_FILE, Check.RECEIVE_FILE),
            )
        }
        // Queue B and A's independent sends before waiting on deliveries. Send acceptance alone is not delivery.
        record(Check.SEND_TEXT) { result(send("synthetic text sample")) }
        fun filename(sample: Sample) = "privcord-test-$code-${sample.name}"
        for (sample in media) record(sample.sent) {
            val queued = withTimeoutOrNull(15_000) {
                engine.sendFile(peerId, filename(sample), sample.mime, sample.bytes).isSuccess
            }
            queued?.let { result(it) } ?: Outcome.TIMED_OUT
        }
        record(Check.RECEIVE_TEXT) {
            if (waitFor(40_000) { true.takeIf { seen("synthetic text sample") } } == null) Outcome.TIMED_OUT else Outcome.PASSED
        }
        for (sample in media) record(sample.received) {
            val bytesMatch = waitFor(40_000) {
                val message = incoming().lastOrNull {
                    it.type == MessageType.FILE && it.file?.let { file ->
                        file.name == filename(sample) && file.size == sample.bytes.size && file.mime == sample.mime
                    } == true
                }
                message?.let { engine.getFile(it.messageId)?.second?.contentEquals(sample.bytes) }
            }
            bytesMatch?.let { result(it) } ?: Outcome.TIMED_OUT
        }
        var remote: PhoneReport? = null
        record(Check.PAIR_REPORT) {
            val prefix = marker + "results "
            val sent = send("results " + report().encode())
            remote = waitFor(60_000) {
                incoming().asReversed().firstNotNullOfOrNull {
                    if (it.type == MessageType.TEXT && it.text.startsWith(prefix)) {
                        PhoneReport.decode(it.text.removePrefix(prefix))
                    } else null
                }
            }
            when {
                !sent -> Outcome.FAILED
                remote == null -> Outcome.TIMED_OUT
                else -> Outcome.PASSED
            }
        }
        return DiagnosticRun(role, report(), remote)
    }

    private data class Sample(
        val name: String, val mime: String, val bytes: ByteArray, val sent: Check, val received: Check,
    )
}
