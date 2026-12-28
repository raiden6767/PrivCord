import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { REACTION_EMOJI, MAX_FILE_BYTES, formatBytes, isInlineAudio, isInlineImage, isInlineVideo, type DeliveryState } from '@duochat/protocol';
import type { FileMeta } from '../lib/chatTypes';
import type { UiMessage } from '../lib/chatTypes';
import { formatDay, formatTime } from '../lib/format';
import { copyText } from '../lib/clipboard';
import { playedBars, seekableWav, waveformFor } from '../lib/waveform';
import { Avatar } from './Avatar';
import {
  AlertIcon,
  CheckCheckIcon,
  CheckIcon,
  ChatIcon,
  ClockIcon,
  CopyIcon,
  DownloadIcon,
  FileIcon,
  PauseIcon,
  PlayIcon,
  ReplyIcon,
} from './Icons';

type SaveFile = (messageId: string, name: string) => Promise<boolean>;
type LoadFile = (messageId: string) => Promise<{ blob: Blob; meta: FileMeta } | null>;

const SPEEDS = [1, 1.5, 2];
let lastSpeed = 1; // remembered in memory only

/** A small ring for a transfer in progress: the percent in the middle, `value` from 0 to 1. */
function ProgressRing({ value }: { value: number }) {
  const pct = Math.round(Math.min(1, Math.max(0, value)) * 100);
  const r = 14;
  const c = 2 * Math.PI * r;
  return (
    <div className="progress-ring" title={`Transfer progress: ${pct}%`} role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100} aria-label="Transfer progress">
      <svg viewBox="0 0 36 36" width="36" height="36" aria-hidden="true">
        <circle className="progress-ring-track" cx="18" cy="18" r={r} />
        <circle className="progress-ring-arc" cx="18" cy="18" r={r} strokeDasharray={`${(c * pct) / 100} ${c}`} transform="rotate(-90 18 18)" />
      </svg>
      <span>{pct}</span>
    </div>
  );
}

/**
 * A voice note: a waveform of the real audio (about 48 bars, the played part highlighted, a click seeks) with a play
 * button and a 1x / 1.5x / 2x speed button. When the audio cannot be decoded the browser's own controls are shown.
 */
function AudioPlayer({ src, blob, label, id }: { src: string; blob: Blob; label: string; id: string }) {
  const ref = useRef<HTMLAudioElement>(null);
  const [speed, setSpeed] = useState(lastSpeed);
  const [waveform, setWaveform] = useState<Awaited<ReturnType<typeof waveformFor>> | null>(null);
  const [playing, setPlaying] = useState(false);
  const [position, setPosition] = useState(0);
  const [mediaDuration, setMediaDuration] = useState(0);
  const [needsSeekableSource, setNeedsSeekableSource] = useState(false);
  const [seekableSrc, setSeekableSrc] = useState<string | null>(null);
  const resume = useRef<{ position: number; play: boolean } | null>(null);
  const peaks = waveform?.peaks;
  const duration = Number.isFinite(mediaDuration) && mediaDuration > 0 ? mediaDuration : waveform?.duration ?? 0;
  const played = playedBars(position, duration, peaks?.length ?? 0);
  useEffect(() => {
    if (ref.current) ref.current.playbackRate = speed;
  }, [speed, src]);
  useEffect(() => {
    const controller = new AbortController();
    setWaveform(null);
    setPosition(0);
    setMediaDuration(0);
    setNeedsSeekableSource(false);
    void (async () => {
      try {
        const decoded = await waveformFor(id, blob, 48, controller.signal);
        if (!controller.signal.aborted) setWaveform(decoded);
      } catch {
        /* the plain player stays */
      }
    })();
    return () => {
      controller.abort();
    };
  }, [blob, id]);
  useEffect(() => {
    if (!needsSeekableSource) return;
    let active = true;
    let url: string | undefined;
    const controller = new AbortController();
    void seekableWav(blob, controller.signal).then((wav) => {
      const audio = ref.current;
      if (!active || !audio || !wav) return;
      resume.current = { position: audio.currentTime, play: !audio.paused };
      url = URL.createObjectURL(wav);
      setSeekableSrc(url);
    }).catch(() => undefined);
    return () => {
      active = false;
      controller.abort();
      resume.current = null;
      if (url) URL.revokeObjectURL(url);
      setSeekableSrc(null);
    };
  }, [blob, needsSeekableSource]);
  const seekTo = (seconds: number) => {
    const audio = ref.current;
    if (!audio || duration <= 0) return;
    audio.currentTime = Math.min(duration, Math.max(0, seconds));
    setPosition(audio.currentTime);
  };
  const time = (seconds: number) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, '0')}`;
  return (
    <div className={peaks ? "audio-row audio-row-waveform" : "audio-row"}>
      <audio
        ref={ref}
        className="file-audio"
        src={seekableSrc ?? src}
        controls={!peaks}
        hidden={!!peaks}
        preload="metadata"
        aria-label={label}
        onLoadedMetadata={(e) => {
          const audio = e.currentTarget;
          audio.playbackRate = speed;
          if (!seekableSrc && !Number.isFinite(audio.duration)) setNeedsSeekableSource(true);
          if (seekableSrc && resume.current) {
            const saved = resume.current;
            resume.current = null;
            audio.currentTime = Math.min(saved.position, audio.duration);
            if (saved.play) void audio.play().catch(() => undefined);
          }
        }}
        onDurationChange={(e) => setMediaDuration(e.currentTarget.duration)}
        onTimeUpdate={(e) => setPosition(e.currentTarget.currentTime)}
        onSeeked={(e) => setPosition(e.currentTarget.currentTime)}
        onPlay={() => setPlaying(true)}
        onPause={() => setPlaying(false)}
        onEnded={() => setPlaying(false)}
      />
      {peaks ? (
        <>
          <button
            type="button"
            className="icon-button subtle audio-play"
            aria-label={playing ? `Pause ${label}` : `Play ${label}`}
            onClick={() => (playing ? ref.current?.pause() : void ref.current?.play())}
          >
            {playing ? <PauseIcon size={17} /> : <PlayIcon size={17} />}
          </button>
          <div
            className="waveform"
            role="slider"
            tabIndex={0}
            aria-label={`${label} position`}
            aria-valuemin={0}
            aria-valuemax={duration}
            aria-valuenow={Math.min(position, duration)}
            aria-valuetext={`${time(position)} of ${time(duration)}`}
            onClick={(e) => {
              const box = e.currentTarget.getBoundingClientRect();
              if (box.width > 0) seekTo(((e.clientX - box.left) / box.width) * duration);
            }}
            onKeyDown={(e) => {
              const a = ref.current;
              if (!a) return;
              if (e.key === 'ArrowRight') seekTo(a.currentTime + 1);
              else if (e.key === 'ArrowLeft') seekTo(a.currentTime - 1);
              else if (e.key === 'Home') seekTo(0);
              else if (e.key === 'End') seekTo(duration);
              else return;
              e.preventDefault();
            }}
          >
            {peaks.map((p, i) => (
              <span key={i} className={i < played ? 'on' : ''} style={{ height: `${Math.max(3, Math.round(p * 28))}px` }} />
            ))}
          </div>
          <span className="audio-time">{time(position)} / {time(duration)}</span>
        </>
      ) : null}
      <button
        type="button"
        className="button ghost small speed-button"
        aria-label={`Playback speed ${speed}x, change`}
        onClick={() => {
          lastSpeed = SPEEDS[(SPEEDS.indexOf(speed) + 1) % SPEEDS.length]!;
          setSpeed(lastSpeed);
        }}
      >
        {speed}x
      </button>
    </div>
  );
}

/** Previews of files up to this size load by themselves; a bigger one waits until it is asked for (it is the whole file). */
/** Files above this are saved straight to disk by the shell instead of being loaded into the page. */
const DIRECT_SAVE_BYTES = 64 * 1024 * 1024;

const AUTO_PREVIEW_BYTES = 8 * 1024 * 1024;

/** How many times a file that is not stored yet is looked for again by itself. */
const MISSING_RETRIES = 8;
/** Files over this are not put into a backup (it holds about 50 MB of files); they still reach your other devices. */
const NOT_BACKED_UP_BYTES = 50 * 1024 * 1024;

/** A received or sent file: a preview for safe image types, a card with Save for everything else. */
function FileBubble({ message, loadFile, saveFile }: { message: UiMessage; loadFile: LoadFile; saveFile?: SaveFile }) {
  const meta = message.file;
  const [url, setUrl] = useState<string | null>(null);
  const [blob, setBlob] = useState<Blob | null>(null);
  const [missing, setMissing] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const savingRef = useRef(false);
  // How many times the file has been looked for again: it may still be on its way from another of the person's devices.
  const [tries, setTries] = useState(0);
  const [manualRetry, setManualRetry] = useState(0);
  const [viewing, setViewing] = useState(false);
  const isImage = !!meta && isInlineImage(meta.mime);
  const isVideo = !!meta && isInlineVideo(meta.mime);
  const isAudio = !!meta && isInlineAudio(meta.mime);
  const preview = isImage || isVideo || isAudio;
  const previewRef = useRef<HTMLDivElement>(null);
  const [near, setNear] = useState(false);
  const [requested, setRequested] = useState(false);
  const wanted = (requested || (!!meta && meta.size <= AUTO_PREVIEW_BYTES)) && (!meta || meta.size <= DIRECT_SAVE_BYTES);

  const [reservedHeight, setReservedHeight] = useState(0);
  // The full-screen picture: Escape closes it and the keyboard starts on Close, then goes back to the picture's button.
  const closeViewer = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!viewing) return;
    const opener = document.activeElement as HTMLElement | null;
    closeViewer.current?.focus();
    const onKey = (event: KeyboardEvent) => {
      // A dialog opened over it (Ctrl+K) takes its own Escape.
      if (event.key === 'Escape' && !document.querySelector('.modal[data-dialog-depth]')) setViewing(false);
    };
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('keydown', onKey);
      opener?.focus();
    };
  }, [viewing]);
  useEffect(() => {
    const element = previewRef.current;
    if (!preview || !wanted || !element) return;
    if (typeof IntersectionObserver === 'undefined') {
      setNear(true);
      return;
    }
    // Avoid accumulating a Blob and a decoded preview for every attachment
    // crossed while scrolling. Keep playback and open lightboxes intact.
    let visible = true;
    let timer: number | undefined;
    const release = () => {
      const media = element.querySelector<HTMLMediaElement>('audio,video');
      if (visible || viewing || (media && !media.paused)) return;
      setReservedHeight(element.offsetHeight);
      setNear(false);
      setUrl(null);
      setBlob(null);
    };
    const schedule = () => {
      window.clearTimeout(timer);
      if (!visible) timer = window.setTimeout(release, 5000);
    };
    const observer = new IntersectionObserver((entries) => {
      if (!entries.length) return;
      visible = entries[entries.length - 1]!.isIntersecting;
      if (visible) setNear(true);
      schedule();
    }, { root: element.closest('.message-scroll'), rootMargin: '320px 0px' });
    observer.observe(element);
    element.addEventListener('pause', schedule, true);
    return () => {
      window.clearTimeout(timer);
      element.removeEventListener('pause', schedule, true);
      observer.disconnect();
    };
  }, [preview, wanted, viewing]);

  // A file that is not here yet is looked for again, a little less often each time (it can arrive from another device).
  useEffect(() => {
    if (!missing || (preview && wanted && !near) || tries >= MISSING_RETRIES) return;
    const timer = window.setTimeout(() => {
      setMissing(false);
      setTries((n) => n + 1);
    }, Math.min(2000 * 2 ** tries, 30_000));
    return () => window.clearTimeout(timer);
  }, [missing, tries, near, preview, wanted]);

  useEffect(() => {
    if (!preview || !wanted || !near) return;
    // Cleanup revoked the previous object URL; do not keep rendering it while a new provider loads.
    setUrl(null);
    setBlob(null);
    setViewing(false);
    let revoked = false;
    let made: string | null = null;
    void loadFile(message.messageId).then((f) => {
      if (revoked) return;
      if (!f) {
        setMissing(true);
        setSaveError('That file is no longer stored.');
        return;
      }
      made = URL.createObjectURL(f.blob);
      setMissing(false);
      setUrl(made);
      setBlob(f.blob);
    }).catch(() => { if (!revoked) setMissing(true); });
    return () => {
      revoked = true;
      if (made) URL.revokeObjectURL(made);
    };
  }, [message.messageId, preview, wanted, near, loadFile, tries, manualRetry]);

  async function save() {
    if (savingRef.current) return;
    savingRef.current = true;
    setSaving(true);
    setSaveError(null);
    try {
      // Big files never pass through the page: the shell asks where to save and writes them straight to disk.
      if (saveFile && meta && meta.size > DIRECT_SAVE_BYTES) {
        try {
          if (await saveFile(message.messageId, meta.name)) setMissing(false);
        } catch (caught) {
          if (String(caught instanceof Error ? caught.message : caught).includes('no longer stored')) { setMissing(true); setSaveError('That file is no longer stored.'); }
          else setSaveError('Could not save it there. Try another folder.');
        }
        return;
      }
      let f: Awaited<ReturnType<LoadFile>>;
      try {
        f = blob && meta ? { blob, meta } : await loadFile(message.messageId);
      } catch {
        setSaveError('Could not read the file. Try saving again.');
        return;
      }
      if (!f) {
        setMissing(true);
        setSaveError('That file is no longer stored.');
        return;
      }
      setMissing(false);
      // Saved as an opaque download: nothing is ever opened or run by the app.
      const href = URL.createObjectURL(new Blob([f.blob], { type: 'application/octet-stream' }));
      const a = document.createElement('a');
      try {
        a.href = href;
        a.download = f.meta.name;
        document.body.appendChild(a);
        a.click();
        window.setTimeout(() => URL.revokeObjectURL(href), 10_000);
      } catch (e) {
        URL.revokeObjectURL(href);
        throw e;
      } finally { a.remove(); }
    } catch {
      setSaveError('Could not save the file. Try again.');
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }

  if (!meta) return <p className="bubble-text">{message.text}</p>;
  return (
    <div className="file-bubble" ref={previewRef} style={reservedHeight && !missing ? { minHeight: reservedHeight } : undefined}>
      {isImage && url ? (
        <button type="button" className="file-image-button" onClick={() => setViewing(true)} aria-label={`Open ${meta.name}`}>
          <img className="file-image" src={url} alt={meta.name} />
        </button>
      ) : null}
      {viewing && url ? (
        <div className="lightbox" role="dialog" aria-modal="true" aria-label={meta.name} onClick={() => setViewing(false)}>
          <img className="lightbox-image" src={url} alt={meta.name} />
          <div className="lightbox-bar" onClick={(event) => event.stopPropagation()}>
            <button type="button" className="button secondary small" disabled={saving} onClick={() => void save()}>
              <DownloadIcon size={15} />
              Save
            </button>
            <button ref={closeViewer} type="button" className="button ghost small" onClick={() => setViewing(false)}>
              Close
            </button>
            {saveError && <p role="alert" className="status-text error small">{saveError}</p>}
          </div>
        </div>
      ) : null}
      {isVideo && url ? <video className="file-video" src={url} controls preload="metadata" playsInline /> : null}
      {isAudio && url && blob ? <AudioPlayer id={message.messageId} src={url} blob={blob} label={meta.name.startsWith('voice-note') ? 'Voice note' : meta.name} /> : null}
      {preview && meta.size <= DIRECT_SAVE_BYTES && !wanted && !missing ? (
        <button type="button" className="button secondary small" onClick={() => { setRequested(true); setNear(true); }}>
          Load preview ({formatBytes(meta.size)})
        </button>
      ) : null}
      <div className="file-card">
        <span className="file-icon" aria-hidden="true">
          <FileIcon size={22} />
        </span>
        <span className="file-info">
          <strong className="file-name">{meta.name}</strong>
          <span className="small file-size">
            {missing
              ? meta.size > NOT_BACKED_UP_BYTES
                ? 'Not on this device yet. A file this big comes straight from your other device, so both must be on at the same time.'
                : 'Not on this device yet. It arrives when another of your devices sends it.'
              : meta.size > NOT_BACKED_UP_BYTES
                ? `${formatBytes(meta.size)} · not included in backups`
                : formatBytes(meta.size)}
          </span>
        </span>
        {!missing ? (
          <button type="button" className="icon-button subtle" disabled={saving} onClick={() => void save()} aria-label={`Save ${meta.name}`} title="Save">
            <DownloadIcon size={17} />
          </button>
        ) : preview && wanted ? (
          <button type="button" className="button secondary small" onClick={() => { setMissing(false); setTries(0); setManualRetry((n) => n + 1); }}>
            Check again
          </button>
        ) : (
          <button type="button" className="button secondary small" disabled={saving} onClick={() => void save()}>
            Try saving again
          </button>
        )}
      </div>
      {saveError ? (
        <p className="status-text error small" role="alert">
          {saveError}
        </p>
      ) : null}
      {message.progress !== undefined ? (
        <ProgressRing value={message.progress} />
      ) : null}
    </div>
  );
}

function DeliveryIndicator({
  onInspect,
  state,
  onRetry,
  detail,
}: {
  onInspect?: () => void;
  state: DeliveryState;
  onRetry: () => void;
  detail?: string;
}) {
  const titles: Record<DeliveryState, string> = {
    QUEUED: 'Waiting for a connection to send',
    SENT: 'Sent',
    DELIVERED: 'Delivered to at least one of their devices',
    READ: 'Read on at least one of their devices',
    FAILED: "Couldn't send. Click to try again",
    EXPIRED: 'Delivery window expired. Click to try again',
    CANCELLED: 'Sending stopped. Click to try again',
  };
  if (detail) titles[state] = `${titles[state]} · ${detail}`;
  const retryLabels: Partial<Record<DeliveryState, string>> = {
    FAILED: 'Not delivered · Retry',
    EXPIRED: 'Expired · Retry',
    CANCELLED: 'Stopped · Retry',
  };
  const retryLabel = retryLabels[state];
  if (retryLabel) {
    return (
      <button
        type="button"
        className="delivery-indicator failed"
        onClick={onRetry}
        title={titles[state]}
        aria-label={titles[state]}
      >
        <AlertIcon size={13} />
        <span className="delivery-failed-label">{retryLabel}</span>
      </button>
    );
  }
  const icon =
    state === 'QUEUED' ? (
      <ClockIcon size={13} />
    ) : state === 'SENT' || state === 'DELIVERED' ? (
      <CheckIcon size={13} />
    ) : (
      <CheckCheckIcon size={14} className={state === 'READ' ? 'read' : undefined} />
    );
  return (
    <button type="button" className="delivery-indicator inspect-status" onClick={onInspect} title={titles[state]} aria-label={titles[state]}>
      {icon}
    </button>
  );
}

export function MessageList({
  convId,
  scrollPositions,
  messages,
  isGroup,
  empty,
  onRetry,
  onReply,
  loadFile,
  saveFile,
  canReply = true,
  showDelivery = true,
  onMute,
  onReact,
  onDelete,
  onCancelQueued,
  onDetails,
  focusId,
  onFocused,
  earlier = 0,
  onLoadEarlier,
}: {
  convId: string;
  scrollPositions?: Map<string, number>;
  /** Older messages of this chat that are not loaded yet, and a way to load another page of them. */
  earlier?: number;
  onLoadEarlier?: () => Promise<void>;
  /** Message to scroll to and flash (from search). */
  focusId?: string | null;
  onFocused?: () => void;
  onReact?: (messageId: string, emoji: string) => void;
  onDelete?: (messageId: string, everyone: boolean) => void;
  onCancelQueued?: (messageId: string, file: boolean) => void;
  /** Show who got the message and how. */
  onDetails?: (message: UiMessage) => void;
  messages: UiMessage[];
  isGroup: boolean;
  empty: string;
  onRetry: (messageId: string) => void;
  onReply: (message: UiMessage) => void;
  loadFile: LoadFile;
  saveFile?: SaveFile;
  /** Channels have no replies (the quote has nowhere to travel). */
  canReply?: boolean;
  showDelivery?: boolean;
  /** Channels: hide one person's messages. */
  onMute?: (uid: string) => void;
}) {
  const [muteOffer, setMuteOffer] = useState<string | null>(null);
  const [menuFor, setMenuFor] = useState<string | null>(null);
  /** Open the menu under the bubble when there is no room above it. */
  const [menuDown, setMenuDown] = useState(false);

  useEffect(() => {
    if (!menuFor) return;
    const close = (event: MouseEvent) => {
      if (!(event.target as HTMLElement).closest('.bubble-menu, .bubble-more')) setMenuFor(null);
    };
    document.addEventListener('mousedown', close);
    return () => document.removeEventListener('mousedown', close);
  }, [menuFor]);

  useEffect(() => {
    if (!focusId) return;
    const el = scrollRef.current?.querySelector(`[data-mid="${CSS.escape(focusId)}"]`);
    if (!el) return;
    pinnedRef.current = false;
    el.scrollIntoView({ block: 'center' });
    el.classList.add('flash');
    window.setTimeout(() => el.classList.remove('flash'), 1400);
    onFocused?.();
  }, [focusId, messages]);
  const byId = useMemo(() => new Map(messages.map((m) => [m.messageId, m])), [messages]);
  function jumpTo(id: string) {
    const el = scrollRef.current?.querySelector(`[data-mid="${CSS.escape(id)}"]`);
    if (!el) return;
    el.scrollIntoView({ block: 'center', behavior: window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
    el.classList.add('flash');
    window.setTimeout(() => el.classList.remove('flash'), 1400);
  }
  const scrollRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);
  /** True while the view follows the newest message. Scrolling up by hand turns it off; reaching the bottom turns it on. */
  const pinnedRef = useRef(true);
  const previousMessagesRef = useRef(messages);
  const [unseen, setUnseen] = useState(0);
  const [copyStatus, setCopyStatus] = useState<'copied' | 'failed' | null>(null);

  async function handleCopy(text: string) {
    const copied = await copyText(text);
    setCopyStatus(copied ? 'copied' : 'failed');
    window.setTimeout(() => setCopyStatus(null), 1800);
  }

  const [loadingEarlier, setLoadingEarlier] = useState(false);
  /** Load a page of older messages and keep what the person is reading where it was. */
  async function loadEarlier() {
    const element = scrollRef.current;
    if (!onLoadEarlier || !element || loadingEarlier) return;
    const previousTop = element.scrollTop;
    const fromBottom = element.scrollHeight - previousTop;
    setLoadingEarlier(true);
    try {
      await onLoadEarlier();
    } finally {
      // A switched conversation has its own scroller and loading state.
      if (scrollRef.current === element) {
        setLoadingEarlier(false);
        requestAnimationFrame(() => {
          // Leave a newer scroll (or the browser’s own anchoring) alone.
          if (scrollRef.current === element && element.scrollTop === previousTop) {
            element.scrollTop = element.scrollHeight - fromBottom;
          }
        });
      }
    }
  }

  function toBottom(behavior: ScrollBehavior = 'auto') {
    const element = scrollRef.current;
    if (element) element.scrollTo({ top: element.scrollHeight, behavior });
  }

  // Restore the reader’s position unless a search result takes precedence.
  useLayoutEffect(() => {
    const element = scrollRef.current;
    const saved = scrollPositions?.get(convId);
    pinnedRef.current = saved === undefined;
    previousMessagesRef.current = messages;
    setUnseen(0);
    if (element && saved !== undefined) element.scrollTop = saved;
    else toBottom();
  }, [convId]);

  // New messages: follow them while pinned (or when we sent it); otherwise count them for the jump button.
  useLayoutEffect(() => {
    const previous = previousMessagesRef.current;
    previousMessagesRef.current = messages;
    const last = messages.at(-1);
    const previousLast = previous.at(-1);
    if (!last || last.messageId === previousLast?.messageId) return;
    // Deleting the latest message can reveal an older one. That is not a new arrival.
    const before = previousLast ? messages.findIndex((m) => m.messageId === previousLast.messageId) : -1;
    if (before < 0 && previous.some((m) => m.messageId === last.messageId)) return;
    // Several messages can arrive in one update (coming back online): count them all, not just the newest.
    const fresh = before >= 0 ? messages.slice(before + 1).filter((m) => !m.own).length : 1;
    if (pinnedRef.current || last.own || !previousLast) {
      pinnedRef.current = true;
      toBottom();
    } else {
      setUnseen((n) => n + fresh);
    }
  }, [messages]);

  // Photos, videos and quotes change height after they appear: keep following the bottom while pinned.
  useEffect(() => {
    const inner = innerRef.current;
    if (!inner || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      if (pinnedRef.current) toBottom();
    });
    observer.observe(inner);
    return () => observer.disconnect();
  }, [messages.length === 0]);

  function onScroll() {
    const element = scrollRef.current;
    if (!element) return;
    const distance = element.scrollHeight - element.scrollTop - element.clientHeight;
    if (distance > 120) scrollPositions?.set(convId, element.scrollTop);
    else scrollPositions?.delete(convId);
    if (distance < 40) {
      pinnedRef.current = true;
      setUnseen(0);
    } else if (distance > 120) {
      pinnedRef.current = false;
    }
  }

  // Reading older messages must not be undone by a message arriving at the same moment.
  function onWheel(event: React.WheelEvent) {
    if (event.deltaY < 0) pinnedRef.current = false;
  }

  if (messages.length === 0) {
    return (
      <div className="message-scroll empty" ref={scrollRef}>
        <div className="empty-state small">
          <span className="conversation-empty-icon" aria-hidden="true"><ChatIcon size={26} /></span>
          <h2>No messages yet</h2>
          <p>{empty}</p>
        </div>
      </div>
    );
  }

  let lastDay = '';
  let lastSender: string | null = null;
  let lastTimestamp = 0;

  return (
    <div className="message-scroll" ref={scrollRef} onScroll={onScroll} onWheel={onWheel} onTouchMove={() => { if (scrollRef.current && scrollRef.current.scrollHeight - scrollRef.current.scrollTop - scrollRef.current.clientHeight > 120) pinnedRef.current = false; }}>
      <div className="message-inner" ref={innerRef}>
        {earlier > 0 && onLoadEarlier ? (
          <button type="button" className="load-earlier" disabled={loadingEarlier} onClick={() => void loadEarlier()}>
            {loadingEarlier ? 'Loading…' : `Load earlier messages (${earlier})`}
          </button>
        ) : null}
        {messages.map((message, index) => {
          const day = formatDay(message.clientCreatedAt);
          const showDay = day !== lastDay;
          if (showDay) lastDay = day;
          const own = message.own;
          const grouped =
            !showDay &&
            lastSender === message.senderId &&
            message.clientCreatedAt - lastTimestamp < 4 * 60_000;
          lastSender = message.senderId;
          lastTimestamp = message.clientCreatedAt;
          const showAvatar =
            !own && !grouped;
          return (
            <div key={message.messageId} data-mid={message.messageId}
              className={message.type === 'file' ? undefined : 'message-item'}
              data-expanded={menuFor === message.messageId || muteOffer === message.messageId ? '' : undefined}>
              {showDay ? (
                <div className="day-separator">
                  <span>{day}</span>
                </div>
              ) : null}
              <div
                className={`message-row ${own ? 'own' : 'theirs'} ${
                  grouped ? 'grouped' : ''
                }`}
              >
                {!own && isGroup ? (
                  <span className="message-avatar-slot">
                    {showAvatar ? <Avatar name={message.senderName} size={28} /> : null}
                  </span>
                ) : null}
                <div
                  className={`bubble ${own ? 'own' : 'theirs'}`}
                  title={new Date(message.clientCreatedAt).toISOString()}
                  onContextMenu={(event) => {
                    // Right-click replies (the touch-screen equivalent of press and hold).
                    if (!canReply) return;
                    event.preventDefault();
                    onReply(message);
                  }}
                >
                  {!own && isGroup && !grouped ? (
                    onMute ? (
                      <span className="bubble-sender">
                        <button type="button" className="sender-button" onClick={() => setMuteOffer(muteOffer === message.messageId ? null : message.messageId)}>
                          {message.senderName}
                        </button>
                        {muteOffer === message.messageId ? (
                          <button type="button" className="chip chip-button" onClick={() => { onMute(message.senderId); setMuteOffer(null); }}>
                            Mute this person
                          </button>
                        ) : null}
                      </span>
                    ) : (
                      <span className="bubble-sender">{message.senderName}</span>
                    )
                  ) : null}
                  {message.deleted ? (
                    <p className="bubble-text deleted">This message was deleted</p>
                  ) : null}
                  {!message.deleted && message.replyTo ? (
                    <button type="button" className="quote" onClick={() => jumpTo(message.replyTo!.id)} title="Go to the original message">
                      <strong>{message.replyTo.author === message.senderId ? message.senderName : byId.get(message.replyTo.id)?.senderName ?? 'Earlier message'}</strong>
                      <span>{message.replyTo.preview}</span>
                    </button>
                  ) : null}
                  {message.deleted ? null : message.type === 'file' ? (
                    <FileBubble message={message} loadFile={loadFile} saveFile={saveFile} />
                  ) : (
                    <div>
                      {message.mentionsMe ? <strong className="small">Mentioned you</strong> : null}
                      <p className="bubble-text">{message.text}</p>
                    </div>
                  )}
                  {message.reactionChips.length > 0 ? (
                    <div className="reactions">
                      {message.reactionChips.map((r) => (
                        <button
                          key={r.emoji}
                          type="button"
                          className={`reaction ${r.mine ? 'mine' : ''}`}
                          aria-label={`${r.emoji} ${r.count}${r.mine ? ', yours' : ''}`}
                          onClick={() => onReact?.(message.messageId, r.emoji)}
                        >
                          {r.emoji} {r.count}
                        </button>
                      ))}
                    </div>
                  ) : null}
                  <span className="bubble-meta">
                    <button
                      type="button"
                      className="bubble-copy bubble-more"
                      onClick={(event) => {
                        const room = event.currentTarget.getBoundingClientRect().top - (scrollRef.current?.getBoundingClientRect().top ?? 0);
                        setMenuDown(room < 150);
                        setMenuFor(menuFor === message.messageId ? null : message.messageId);
                      }}
                      title="More"
                      aria-label="More actions"
                    >
                      ⋯
                    </button>
                    {message.deleted ? null : canReply ? (
                      <button
                        type="button"
                        className="bubble-copy"
                        onClick={() => onReply(message)}
                        title="Reply"
                        aria-label="Reply to this message"
                      >
                        <ReplyIcon size={12} />
                      </button>
                    ) : null}
                    {!message.deleted && message.type === 'text' ? (
                      <button
                        type="button"
                        className="bubble-copy"
                        onClick={() => void handleCopy(message.text)}
                        title="Copy message"
                        aria-label="Copy message"
                      >
                        <CopyIcon size={12} />
                      </button>
                    ) : null}
                    <span className="bubble-time">{formatTime(message.clientCreatedAt)}</span>
                    {own && showDelivery ? (
                      <DeliveryIndicator
                        onInspect={() => onDetails?.(message)}
                        state={message.tick}
                        detail={
                          isGroup && message.total > 1
                            ? `${message.delivered} of ${message.total}`
                            : message.file && message.file.size > MAX_FILE_BYTES
                              ? `Files over ${formatBytes(MAX_FILE_BYTES)} need the latest PrivCord on both sides, and room on their device: ask them to update or free some space`
                              : undefined
                        }
                        onRetry={() => onRetry(message.messageId)}
                      />
                    ) : null}
                  </span>
                  {menuFor === message.messageId ? (
                    <div className={`bubble-menu ${menuDown ? 'down' : ''} ${own ? 'own-side' : 'their-side'}`} role="menu">
                      {onReact && canReply && !message.deleted ? (
                        <div className="emoji-row">
                          {REACTION_EMOJI.map((e) => (
                            <button key={e} type="button" aria-label={`React ${e}`} onClick={() => { onReact(message.messageId, e); setMenuFor(null); }}>
                              {e}
                            </button>
                          ))}
                        </div>
                      ) : null}
                      {own && !message.deleted && onDetails ? (
                        <button type="button" role="menuitem" onClick={() => { onDetails(message); setMenuFor(null); }}>
                          Delivery details
                        </button>
                      ) : null}
                      {onCancelQueued && own && !message.deleted &&
                        ((message.type === 'text' && message.deliveryState === 'QUEUED') ||
                          (message.type === 'file' && (message.deliveryState === 'QUEUED' || message.deliveryState === 'SENT'))) ? (
                        <button type="button" role="menuitem" onClick={() => { onCancelQueued(message.messageId, message.type === 'file'); setMenuFor(null); }}>
                          {message.type === 'file' ? 'Stop sending file' : 'Cancel and remove queued send'}
                        </button>
                      ) : null}
                      <button type="button" role="menuitem" onClick={() => { onDelete?.(message.messageId, false); setMenuFor(null); }}>
                        Delete for me
                      </button>
                      {own && !message.deleted && canReply ? (
                        <button type="button" role="menuitem" onClick={() => { onDelete?.(message.messageId, true); setMenuFor(null); }}>
                          Delete for everyone
                        </button>
                      ) : null}
                    </div>
                  ) : null}
                </div>
              </div>
            </div>
          );
        })}
      </div>
      {unseen > 0 ? (
        <button
          type="button"
          className="jump-latest"
          onClick={() => {
            pinnedRef.current = true;
            setUnseen(0);
            toBottom('smooth');
          }}
        >
          ↓ {unseen} new {unseen === 1 ? 'message' : 'messages'}
        </button>
      ) : null}
      {copyStatus ? (
        <div
          className={`copy-toast ${copyStatus === 'failed' ? 'error' : ''}`}
          role="status"
          aria-live="polite"
        >
          {copyStatus === 'copied' ? 'Message copied' : 'Could not copy message'}
        </div>
      ) : null}
    </div>
  );
}
