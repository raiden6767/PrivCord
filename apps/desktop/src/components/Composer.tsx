import type { BigFileProgress, ChatEngineApi } from '../lib/engineApi';
import { useLinkedDraft } from '../lib/linkedDraft';
import { displayMentions, encodeMentions, type MentionChoice } from '../lib/mentions';
import { useEffect, useRef, useState, type ClipboardEvent, type DragEvent, type KeyboardEvent } from 'react';
import { MAX_TEXT_LENGTH, countCodePoints, formatBytes } from '@duochat/protocol';
import { ClockIcon, MicIcon, PaperclipIcon, SendIcon, XIcon } from './Icons';
import type { ScheduledMessage } from '../lib/chatTypes';

export function Composer({
  onSend,
  disabled,
  placeholder,
  reply,
  onCancelReply,
  onSendFile,
  isChannel = false,
  onSchedule,
  quickTimes,
  scheduled = [],
  onCancelScheduled,
  mentions = [],
  draftTool,
  draftConversation,
  draftRevision,
}: {
  /** Send later (friends and groups; not channels). */
  onSchedule?: (text: string, at: number) => Promise<{ ok: true } | { ok: false; error: string }>;
  /** Ready-made times to offer (in an hour, this evening, tomorrow morning). */
  quickTimes?: () => Promise<{ label: string; at: number }[]>;
  /** Messages waiting in this conversation. */
  scheduled?: ScheduledMessage[];
  onCancelScheduled?: (id: string) => void;
  /** Public channels carry text only. */
  isChannel?: boolean;
  mentions?: MentionChoice[];
  draftTool?: ChatEngineApi["chatTool"];
  draftConversation?: string;
  draftRevision?: number;
  onSend: (text: string) => Promise<{ ok: true } | { ok: false; error: string }>;
  onSendFile: (file: File, progress?: BigFileProgress) => Promise<{ ok: true } | { ok: false; error: string }>;
  disabled: boolean;
  placeholder: string;
  reply: { name: string; preview: string } | null;
  onCancelReply: () => void;
}) {
  const fileInput = useRef<HTMLInputElement>(null);
  const recorder = useRef<MediaRecorder | null>(null);
  const recordChunks = useRef<Blob[]>([]);
  const recordStop = useRef<number | undefined>(undefined);
  const cancelled = useRef(false);
  const [recording, setRecording] = useState(0);
  const [dragging, setDragging] = useState(false);
  const [uploading, setUploading] = useState(false);
  const uploadingRef = useRef(false);
  /** A big file being copied into the engine: how far it is, and how to stop it. */
  const [staging, setStaging] = useState<{ name: string; sent: number; total: number } | null>(null);
  const stagingAbort = useRef<AbortController | null>(null);
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const changeText = useLinkedDraft(draftTool, draftConversation, draftRevision, setText, setError);
  /** What the box holds right now, for code that resumes after a send and must not wipe what was typed meanwhile. */
  const textNow = useRef(text);
  textNow.current = text;
  /** After a send or schedule, clear what went out and keep anything typed after it. */
  function clearSent(sent: string) {
    const now = textNow.current;
    changeText(now === sent ? '' : now.startsWith(sent) ? now.slice(sent.length).trimStart() : now);
  }
  const [sending, setSending] = useState(false);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const sendingRef = useRef(false);
  const [picking, setPicking] = useState(false);
  const [when, setWhen] = useState('');

  const [mentionOpen, setMentionOpen] = useState(false);
  const outgoing = encodeMentions(text, mentions);
  const length = countCodePoints(outgoing);
  const overLimit = length > MAX_TEXT_LENGTH;

  useEffect(() => {
    const element = textareaRef.current;
    if (!element) return;
    element.style.height = '0px';
    element.style.height = `${Math.min(element.scrollHeight, 180)}px`;
  }, [text]);

  async function submit() {
    if (disabled || sending) return;
    const sent = text;
    const result = await onSend(outgoing);
    if (result.ok) {
      clearSent(sent);
      setError(null);
      requestAnimationFrame(() => textareaRef.current?.focus());
    } else {
      setError(result.error);
    }
  }

  const [quick, setQuick] = useState<{ label: string; at: number }[]>([]);
  useEffect(() => {
    if (picking && quickTimes) void quickTimes().then(setQuick, () => setQuick([]));
  }, [picking, quickTimes]);

  async function schedule(chosen?: number) {
    const at = chosen ?? new Date(when).getTime();
    if (disabled || !onSchedule || reply || !text.trim() || overLimit || !Number.isFinite(at) || sendingRef.current) return;
    if (at <= Date.now()) {
      setError('Choose a time in the future.');
      return;
    }
    sendingRef.current = true;
    setSending(true);
    const sent = text;
    try {
      const result = await onSchedule(outgoing, at);
      if (result.ok) {
        clearSent(sent);
        setError(null);
        setPicking(false);
        setWhen('');
      } else {
        setError(result.error);
      }
    } finally {
      sendingRef.current = false;
      setSending(false);
    }
  }

  async function send() {
    if (!text.trim() || overLimit || sendingRef.current) return;
    sendingRef.current = true;
    setSending(true);
    try {
      await submit();
    } finally {
      sendingRef.current = false;
      setSending(false);
    }
  }

  function handleKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    // Enter that confirms an input-method word (Chinese, Japanese, Korean) must not send the half-typed message.
    if (event.nativeEvent.isComposing) return;
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      void send();
    }
    if (event.key === 'Escape' && reply) onCancelReply();
  }

  async function sendFiles(files: File[]) {
    if (disabled || !mounted.current || files.length === 0) return;
    // Say so rather than drop them: a voice note stopped, or files dropped, while another file is still going out.
    if (uploadingRef.current) {
      setError(`Wait for the file being sent to finish, then send ${files.length === 1 ? files[0]!.name : 'these files'} again.`);
      return;
    }
    uploadingRef.current = true;
    setUploading(true);
    try {
      // One at a time: each goes to every recipient before the next starts.
      for (const file of files.slice(0, 5)) {
        if (!mounted.current) return;
        const abort = new AbortController();
        stagingAbort.current = abort;
        // A file that cannot be read (moved or deleted since it was picked) must show a message, not vanish.
        const result = await onSendFile(file, {
          signal: abort.signal,
          onProgress: (sent, total) => {
            if (mounted.current && !abort.signal.aborted) setStaging(total > 0 ? { name: file.name, sent, total } : null);
          },
        }).catch(() => ({ ok: false as const, error: `Could not read ${file.name}. Check that it is still there and try again.` }));
        stagingAbort.current = null;
        if (!mounted.current) return;
        setStaging(null);
        if (abort.signal.aborted) return;
        if (!result.ok) {
          setError(result.error);
          return;
        }
      }
      setError(files.length > 5 ? `Sent the first 5 files. Send the other ${files.length - 5} again.` : null);
    } finally {
      uploadingRef.current = false;
      if (mounted.current) setUploading(false);
    }
  }

  // Leaving the chat (the composer is keyed by it) while recording: stop and drop the recording, and release the microphone.
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      stagingAbort.current?.abort();
      if (recorder.current) {
        cancelled.current = true;
        if (recorder.current.state !== 'inactive') recorder.current.stop();
      }
    };
  }, []);

  /** Voice note: record from the microphone, send as a small audio file when stopped. */
  async function toggleRecording(cancel = false) {
    if (recorder.current) {
      cancelled.current = cancel;
      if (recorder.current.state !== 'inactive') recorder.current.stop();
      return;
    }
    if (disabled || uploadingRef.current) return;
    let stream: MediaStream | undefined;
    try {
      const captured = await navigator.mediaDevices.getUserMedia({ audio: true });
      stream = captured;
      // The microphone took a moment (or a permission prompt) to open: if the chat was left meanwhile, or a second click
      // already started a recording, this one must not run unseen and be sent to that chat five minutes later.
      if (!mounted.current || recorder.current) {
        stream.getTracks().forEach((t) => t.stop());
        return;
      }
      const mimeType = 'audio/mp4;codecs=mp4a.40.2';
      const options = MediaRecorder.isTypeSupported(mimeType) ? { mimeType } : undefined;
      const rec = new MediaRecorder(stream, options);
      recordChunks.current = [];
      cancelled.current = false;
      rec.ondataavailable = (event) => {
        if (event.data.size > 0) recordChunks.current.push(event.data);
      };
      const started = Date.now();
      let tick: number | undefined;
      rec.onstop = () => {
        window.clearInterval(tick);
        window.clearTimeout(recordStop.current);
        captured.getTracks().forEach((t) => t.stop());
        recorder.current = null;
        setRecording(0);
        if (cancelled.current || recordChunks.current.length === 0) return;
        // "audio/webm;codecs=opus" -> "audio/webm": the codec note is not part of the type we send.
        const type = (rec.mimeType || 'audio/webm').split(';')[0]!.trim();
        const ext = type.includes('ogg') ? 'ogg' : type.includes('mp4') ? 'm4a' : 'webm';
        void sendFiles([new File(recordChunks.current, `voice-note.${ext}`, { type })]);
      };
      // Starting may throw even after permission was granted. Do not keep a recorder or timers until it succeeds.
      rec.start();
      recorder.current = rec;
      tick = window.setInterval(() => setRecording(Math.floor((Date.now() - started) / 1000)), 500);
      setError(null);
      setRecording(1);
      // Five minutes is plenty for a voice note and keeps the file well under the size limit.
      recordStop.current = window.setTimeout(() => recorder.current?.stop(), 5 * 60_000);
    } catch {
      stream?.getTracks().forEach((track) => track.stop());
      if (mounted.current) setError('Could not use the microphone. Check microphone access and try again.');
    }
  }

  function onPaste(event: ClipboardEvent<HTMLTextAreaElement>) {
    const files = Array.from(event.clipboardData.files);
    if (files.length > 0) {
      event.preventDefault();
      void sendFiles(files);
    }
  }

  function onDrop(event: DragEvent<HTMLDivElement>) {
    event.preventDefault();
    setDragging(false);
    void sendFiles(Array.from(event.dataTransfer.files));
  }

  // Like the phone: the round button is the microphone while there is nothing to send, then Send.
  const showMic = !isChannel && (!text.trim() || !!recording);

  return (
    <div
      className={`composer-shell composer-wrapper ${dragging ? 'dragging' : ''}`}
      onDragOver={(event) => {
        event.preventDefault();
        setDragging(true);
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={onDrop}
    >
      {reply ? (
        <div className="reply-bar">
          <div className="reply-bar-text">
            <strong>Replying to {reply.name}</strong>
            <span className="muted small">{reply.preview}</span>
          </div>
          <button type="button" className="icon-button subtle" aria-label="Cancel reply" onClick={onCancelReply}>
            <XIcon size={15} />
          </button>
        </div>
      ) : null}
      {mentions.length > 0 ? (
        <div className="button-row">
          <button type="button" className="button ghost small" disabled={disabled || sending} aria-expanded={mentionOpen} onClick={() => setMentionOpen(!mentionOpen)}>
            Mention
          </button>
          {mentionOpen ? mentions.map(({ uid, label }) => (
            <button key={uid} type="button" className="button secondary small" onClick={() => {
              changeText(`${text.trimEnd()}${text.trim() ? ' ' : ''}@${label} `);
              setMentionOpen(false);
              textareaRef.current?.focus();
            }}>{label}</button>
          )) : null}
        </div>
      ) : null}
      {scheduled.length > 0 ? (
        <ul className="scheduled-list" aria-label="Scheduled messages">
          {scheduled.map((m) => (
            <li key={m.id}>
              <span className="small">
                <ClockIcon size={13} /> {new Date(m.at).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })}
                {' · '}
                {displayMentions(m.text).text.slice(0, 40)}
              </span>
              <button type="button" className="button ghost small" onClick={() => onCancelScheduled?.(m.id)}>
                Cancel
              </button>
            </li>
          ))}
        </ul>
      ) : null}
      {picking && !reply ? (
        <div className="schedule-picker">
          {quick.map((q) => (
            <button key={q.label} type="button" className="button secondary small" disabled={sending || !text.trim() || overLimit} onClick={() => void schedule(q.at)}>
              {q.label}
            </button>
          ))}
          <label className="small" htmlFor="schedule-when">
            Or pick a time
          </label>
          <input id="schedule-when" type="datetime-local" value={when} onChange={(e) => setWhen(e.target.value)} />
          <button
            type="button"
            className="button primary small"
            disabled={sending || !when || !text.trim() || overLimit}
            onClick={() => void schedule()}
          >
            Schedule
          </button>
          <button type="button" className="button ghost small" onClick={() => setPicking(false)}>
            Cancel
          </button>
          <span className="muted small">Sent from this device at that time (when it is running).</span>
        </div>
      ) : null}
      {staging ? (
        <div className="composer-staging" role="status">
          <span className="composer-staging-name">
            Preparing {staging.name}: {formatBytes(staging.sent)} of {formatBytes(staging.total)}
          </span>
          <progress max={staging.total} value={staging.sent} aria-label={`Preparing ${staging.name}`} />
          <button type="button" className="button ghost small" onClick={() => stagingAbort.current?.abort()}>
            Cancel
          </button>
        </div>
      ) : null}
      {error ? (
        <div className="composer-error" role="alert">
          {error}
        </div>
      ) : null}

      <div className={`composer ${overLimit ? 'over-limit' : ''}`}>
        <input
          ref={fileInput}
          type="file"
          multiple
          hidden
          aria-label="Choose files to send"
          onChange={(event) => {
            const files = Array.from(event.target.files ?? []);
            event.target.value = '';
            void sendFiles(files);
          }}
        />
        <div className="composer-field">
        {isChannel ? null : (
        <button
          type="button"
          className="icon-button attach-button"
          onClick={() => fileInput.current?.click()}
          disabled={disabled || uploading}
          aria-label="Send a file"
          title="Send a file (up to 2 GB in a direct chat, 50 MB in a group)"
        >
          <PaperclipIcon size={18} />
        </button>
        )}
        {recording ? (
          <button type="button" className="icon-button attach-button" onClick={() => void toggleRecording(true)} aria-label="Cancel the voice note" title="Cancel">
            <XIcon size={16} />
          </button>
        ) : null}
        <textarea
          ref={textareaRef}
          value={text}
          onChange={(event) => {
            changeText(event.target.value);
            if (error) setError(null);
          }}
          onKeyDown={handleKeyDown}
          onPaste={onPaste}
          placeholder={placeholder}
          disabled={disabled}
          rows={1}
          aria-label="Message text"
        />

        <div className="composer-actions">
          {overLimit ? (
            <span className="char-count danger">
              {length}/{MAX_TEXT_LENGTH}
            </span>
          ) : length > MAX_TEXT_LENGTH * 0.9 ? (
            <span className="char-count warning">
              {length}/{MAX_TEXT_LENGTH}
            </span>
          ) : null}

          {onSchedule && !isChannel && text.trim() ? (
            <button
              type="button"
              className="icon-button attach-button"
              onClick={() => setPicking((p) => !p)}
              disabled={disabled || reply !== null}
              aria-label="Send later"
              title={reply ? "Cancel the reply to schedule a standalone message" : "Send later"}
            >
              <ClockIcon size={18} />
            </button>
          ) : null}
        </div>
        </div>
        {showMic ? (
          <button
            type="button"
            className={`send-button mic-button ${recording ? 'recording' : ''}`}
            onClick={() => void toggleRecording()}
            disabled={disabled || uploading}
            aria-label={recording ? 'Stop and send the voice note' : 'Record a voice note'}
            title={recording ? `Recording ${recording}s. Click to send` : 'Record a voice note'}
          >
            <MicIcon size={20} />
          </button>
        ) : (
          <button
            type="button"
            className="send-button"
            onClick={send}
            disabled={disabled || sending || !text.trim() || overLimit}
            aria-label="Send message"
          >
            <SendIcon size={20} />
          </button>
        )}
      </div>
    </div>
  );
}
