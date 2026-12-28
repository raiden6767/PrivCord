import { useEffect, useRef, useState } from 'react';
import type { ChannelView } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { loadNetworkConfig } from '../lib/network';
import { Modal } from './Modal';

const SUGGESTIONS = ['general', 'random', 'help', 'news', 'music', 'tech'];

/** Join a public channel by name, or leave one. Typing a name nobody used before creates it. */
export function ChannelsDialog({
  open,
  onClose,
  engine,
  channels,
  onJoined,
}: {
  open: boolean;
  onClose: () => void;
  engine: ChatEngineApi | null;
  channels: ChannelView[];
  onJoined: (id: string) => void;
}) {
  const [name, setName] = useState('');
  const [area, setArea] = useState('');
  const code = area.trim().toLowerCase().replace(/^#/, '');
  const validArea = /^[0-9bcdefghjkmnpqrstuvwxyz]{2,5}$/.test(code);
  const locationAllowed = loadNetworkConfig(false).transportMode !== 'PRIVATE_NETWORK';
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const joinPending = useRef(false);

  useEffect(() => {
    if (!open) return;
    setName('');
    setArea('');
    setError(null);
  }, [open]);

  async function join(raw: string) {
    if (!engine || joinPending.current) return;
    joinPending.current = true;
    setBusy(true);
    setError(null);
    try {
      const id = await engine.joinChannel(raw);
      onClose();
      onJoined(id);
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : 'Could not join this channel.');
    } finally {
      joinPending.current = false;
      setBusy(false);
    }
  }

  return (
    <Modal open={open} onClose={() => { if (!joinPending.current) onClose(); }} dismissible={!busy} title="Public channels">
      <p className="muted small">
        A channel is an open room. Anyone who types the same name joins the same room, and anyone who knows the name
        can read it. Messages show your name and a short ID. For a private room use a private chat or a group.
      </p>
      <label className="field">
        <span>Channel name</span>
        <input
          value={name}
          disabled={busy}
          maxLength={40}
          placeholder="general"
          aria-label="Channel name"
          onChange={(event) => setName(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && !event.nativeEvent.isComposing && name.trim() && !busy) void join(name);
          }}
        />
      </label>
      <div className="chip-row">
        {SUGGESTIONS.map((s) => (
          <button key={s} type="button" className="chip chip-button" disabled={busy} onClick={() => void join(s)}>
            #{s}
          </button>
        ))}
      </div>
      {error ? (
        <p className="status-text error" role="alert">
          {error}
        </p>
      ) : null}
      <div className="button-row">
        <button type="button" className="button primary" disabled={busy || !name.trim()} onClick={() => void join(name)}>
          {busy ? 'Joining…' : 'Join channel'}
        </button>
      </div>
      {locationAllowed ? (
        <section aria-label="Location channels">
          <h3 className="section-title">Location channels</h3>
          <p className="muted small">Join a public room using a coarse area code. Enter a 2–5 character geohash.</p>
          <label className="field">
            <span>Area code</span>
            <input
              value={area}
              maxLength={12}
              placeholder="u4pru"
              autoCapitalize="none"
              spellCheck={false}
              onChange={(event) => setArea(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Enter' && !event.nativeEvent.isComposing && validArea && !busy) {
                  void join(`area-${code}`);
                }
              }}
            />
          </label>
          <div className="button-row">
            <button type="button" className="button secondary" disabled={busy || !validArea} onClick={() => void join(`area-${code}`)}>
              Join area
            </button>
          </div>
        </section>
      ) : null}
      {channels.length > 0 ? (
        <>
          <h3 className="section-title">Your channels</h3>
          <ul className="member-list">
            {channels.map((c) => (
              <li key={c.id} className="member-row">
                <div className="member-main">
                  <strong>#{c.name}</strong>
                </div>
                <button
                  type="button"
                  className="button ghost small"
                  disabled={busy}
                  onClick={() => {
                    if (joinPending.current) return;
                    onClose();
                    onJoined(c.id);
                  }}
                >
                  Open
                </button>
                <button type="button" className="button ghost small danger" disabled={busy} onClick={() => { if (!joinPending.current) engine?.leaveChannel(c.id); }}>
                  Leave
                </button>
              </li>
            ))}
          </ul>
        </>
      ) : null}
    </Modal>
  );
}
