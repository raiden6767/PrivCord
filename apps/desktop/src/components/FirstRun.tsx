import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { generateRecoveryPhrase, validateRecoveryPhrase } from '@duochat/protocol';
import { createIdentityFromPhrase } from '../lib/identity';
import { copySensitive } from '../lib/clipboard';
import type { AppSettings } from '../lib/settings';
import { BrandMark } from './Avatar';
import { CheckIcon, CopyIcon, KeyIcon, LoaderIcon, LockIcon } from './Icons';
import './firstrun.css';

/** Set once an identity exists, so the chat window can open "Add a friend" the first time it appears. */
export const FIRST_FRIEND_KEY = 'privcord:first-friend';

type Step = 'welcome' | 'name' | 'words' | 'check' | 'restore';

const CREATE_STEPS: { id: Step; label: string }[] = [
  { id: 'welcome', label: 'Welcome' },
  { id: 'name', label: 'Your name' },
  { id: 'words', label: 'Your twelve words' },
  { id: 'check', label: 'Check them' },
];
const RESTORE_STEPS: { id: Step; label: string }[] = [
  { id: 'welcome', label: 'Welcome' },
  { id: 'restore', label: 'Your twelve words' },
];

export interface FirstRunProps {
  settings: AppSettings;
  updateSettings: (patch: Partial<AppSettings>) => void;
  /** An identity was created or restored: start the engine. */
  onIdentityReady: () => void;
  /** Join an account already on another device instead (not offered when the engine cannot). */
  onLinkDevice?: () => void;
}

function pickTest(): [number, number] {
  // One word from each half, so the check is not two neighbours.
  return [Math.floor(Math.random() * 6), 6 + Math.floor(Math.random() * 6)];
}

export function FirstRun({ settings, updateSettings, onIdentityReady, onLinkDevice }: FirstRunProps) {
  const [step, setStep] = useState<Step>('welcome');
  const [name, setName] = useState(settings.displayName);
  const [phrase, setPhrase] = useState('');
  const [passphrase, setPassphrase] = useState('');
  const [passphrase2, setPassphrase2] = useState('');
  const [askPassphrase, setAskPassphrase] = useState(false);
  const [written, setWritten] = useState(false);
  const [copied, setCopied] = useState(false);
  const [test, setTest] = useState<[number, number]>([2, 8]);
  const [answers, setAnswers] = useState<[string, string]>(['', '']);
  const [restoreText, setRestoreText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const heading = useRef<HTMLHeadingElement>(null);

  const words = useMemo(() => (phrase ? phrase.split(' ') : []), [phrase]);
  const steps = step === 'restore' ? RESTORE_STEPS : CREATE_STEPS;
  const at = Math.max(0, steps.findIndex((s) => s.id === step));
  // A new passphrase is typed twice: a typo in a masked field would lock the person out for good.
  const passMismatch = passphrase !== '' && passphrase !== passphrase2;

  // A new screen takes keyboard focus at its heading, so a screen reader reads it and Tab starts from its content.
  useEffect(() => {
    heading.current?.focus({ preventScroll: true });
  }, [step]);

  const go = useCallback((next: Step) => {
    setError(null);
    setStep(next);
  }, []);

  const startCreate = () => go('name');

  const toWords = () => {
    // The twelve words are made when they are first needed, and kept if the person steps back and forward again.
    if (!phrase) {
      setPhrase(generateRecoveryPhrase());
      setTest(pickTest());
    }
    go('words');
  };

  const finish = useCallback(
    async (words12: string, pass: string, creating: boolean) => {
      setBusy(true);
      setError(null);
      try {
        await createIdentityFromPhrase(words12, pass);
        const trimmed = name.trim();
        if (creating && trimmed && trimmed !== settings.displayName) updateSettings({ displayName: trimmed });
        try {
          sessionStorage.setItem(FIRST_FRIEND_KEY, '1');
        } catch {
          // Without storage the window simply does not open "Add a friend" by itself.
        }
        onIdentityReady();
      } catch (e) {
        setError(e instanceof Error ? e.message : 'Could not make your identity. Try again.');
        setBusy(false);
      }
    },
    [name, onIdentityReady, settings.displayName, updateSettings],
  );

  const submitCheck = (event: FormEvent) => {
    event.preventDefault();
    const [a, b] = test;
    const ok =
      answers[0].trim().toLowerCase() === words[a]?.toLowerCase() &&
      answers[1].trim().toLowerCase() === words[b]?.toLowerCase();
    if (!ok) {
      setError('One of those is not right. Look at your twelve words and try again.');
      return;
    }
    if (passMismatch) {
      setError('The two passphrases are not the same. Go back and type them again.');
      return;
    }
    void finish(phrase, passphrase, true);
  };

  const submitRestore = (event: FormEvent) => {
    event.preventDefault();
    const v = validateRecoveryPhrase(restoreText);
    if (!v.ok) {
      setError(v.error || 'That is not a valid set of twelve words.');
      return;
    }
    void finish(restoreText, passphrase, false);
  };

  // Esc goes back one screen, like the Back button.
  const onKeyDown = (event: React.KeyboardEvent) => {
    if (event.key !== 'Escape' || busy) return;
    if (step === 'name' || step === 'restore') go('welcome');
    else if (step === 'words') go('name');
    else if (step === 'check') go('words');
  };

  let body: ReactNode;
  if (step === 'welcome') {
    body = (
      <>
        <h1 ref={heading} tabIndex={-1}>Talk to your people. Nobody in between.</h1>
        <p className="fr-lead">
          Messages go from your device to theirs, sealed so that no server can read them. There is nothing to sign up for.
        </p>
        <button type="button" className="fr-btn fr-main" onClick={startCreate} autoFocus>
          Create my identity
        </button>
        <div className="fr-starts">
          <button type="button" className="fr-row" onClick={() => go('restore')}>
            <span className="fr-ico"><KeyIcon size={20} /></span>
            <span className="fr-row-text">
              <strong>I already have my twelve words</strong>
              <span>Come back to an identity you made before.</span>
            </span>
          </button>
          {onLinkDevice ? (
            <button type="button" className="fr-row" onClick={onLinkDevice}>
              <span className="fr-ico"><LockIcon size={20} /></span>
              <span className="fr-row-text">
                <strong>Link this computer to my phone</strong>
                <span>Use the identity already on your phone. Nothing to retype.</span>
              </span>
            </button>
          ) : null}
        </div>
      </>
    );
  } else if (step === 'name') {
    body = (
      <form
        onSubmit={(event) => {
          event.preventDefault();
          toWords();
        }}
      >
        <h1 ref={heading} tabIndex={-1}>What should friends call you?</h1>
        <p className="fr-lead">Only people you invite will see it.</p>
        <label className="fr-field" htmlFor="fr-name">Your name</label>
        <input
          id="fr-name"
          className="fr-input"
          value={name}
          maxLength={40}
          autoComplete="off"
          placeholder="For example, Sam"
          onChange={(e) => setName(e.target.value)}
          autoFocus
        />
        <p className="fr-help">It goes on your invite. There are no accounts: your identity lives on this computer.</p>
        <div className="fr-actions">
          <button type="submit" className="fr-btn fr-main">Continue</button>
          <button type="button" className="fr-back" onClick={() => go('welcome')}>Back</button>
        </div>
      </form>
    );
  } else if (step === 'words') {
    body = (
      <>
        <h1 ref={heading} tabIndex={-1}>These twelve words are you.</h1>
        <p className="fr-lead">
          They are how you get back in if you lose this computer. We show them once, so write them on paper, in order.
        </p>
        <ol className="fr-words" aria-label="Your twelve words">
          {words.map((w, i) => (
            <li key={i}>{w}</li>
          ))}
        </ol>
        <p className="fr-care">
          <LockIcon size={20} />
          Anyone who has these words can be you. Keep them off screenshots and cloud notes.
        </p>
        {askPassphrase ? (
          <div className="fr-pass">
            <label className="fr-field" htmlFor="fr-pass">Optional passphrase</label>
            <input
              id="fr-pass"
              type="password"
              className="fr-input"
              value={passphrase}
              autoComplete="new-password"
              onChange={(e) => setPassphrase(e.target.value)}
            />
            {passphrase ? (
              <>
                <label className="fr-field" htmlFor="fr-pass2">Repeat passphrase</label>
                <input
                  id="fr-pass2"
                  type="password"
                  className="fr-input"
                  value={passphrase2}
                  autoComplete="new-password"
                  onChange={(e) => setPassphrase2(e.target.value)}
                />
                <p className="fr-error" role="alert">
                  {passMismatch && passphrase2 ? 'The two passphrases are not the same.' : ''}
                </p>
              </>
            ) : null}
            <p className="fr-help">
              If you add one, you will need these words and this exact passphrase to come back. Skip it unless you know you want it.
            </p>
          </div>
        ) : null}
        <label className="fr-check">
          <input type="checkbox" checked={written} onChange={(e) => setWritten(e.target.checked)} />
          I have written them down
        </label>
        <div className="fr-actions">
          <button type="button" className="fr-btn fr-main" disabled={!written || passMismatch} onClick={() => go('check')}>
            Continue
          </button>
          <button
            type="button"
            className="fr-btn fr-quiet"
            onClick={() => {
              copySensitive(phrase);
              setCopied(true);
              window.setTimeout(() => setCopied(false), 2000);
            }}
          >
            {copied ? <CheckIcon size={18} /> : <CopyIcon size={18} />}
            {copied ? 'Copied' : 'Copy the words'}
          </button>
          <button type="button" className="fr-back" onClick={() => go('name')}>Back</button>
        </div>
        {!askPassphrase ? (
          <p className="fr-more">
            <button type="button" className="fr-link" onClick={() => setAskPassphrase(true)}>Add an optional passphrase</button>
          </p>
        ) : null}
      </>
    );
  } else if (step === 'check') {
    body = (
      <form onSubmit={submitCheck}>
        <h1 ref={heading} tabIndex={-1}>Check you wrote them right.</h1>
        <p className="fr-lead">Type two of your words from the paper. This is the only check; we cannot show them again.</p>
        {[0, 1].map((n) => (
          <div key={n} className="fr-pair">
            <label className="fr-field" htmlFor={`fr-w${n}`}>Word {(test[n] ?? 0) + 1}</label>
            <input
              id={`fr-w${n}`}
              className="fr-input"
              value={answers[n]}
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              onChange={(e) => setAnswers((cur) => (n === 0 ? [e.target.value, cur[1]] : [cur[0], e.target.value]))}
              autoFocus={n === 0}
            />
          </div>
        ))}
        <p className="fr-error" role="alert">{error ?? ''}</p>
        <div className="fr-actions">
          <button type="submit" className="fr-btn fr-main" disabled={busy || !answers[0].trim() || !answers[1].trim()}>
            {busy ? <LoaderIcon size={18} className="spin" /> : null}
            Start PrivCord
          </button>
          <button type="button" className="fr-back" onClick={() => go('words')} disabled={busy}>Back</button>
        </div>
      </form>
    );
  } else {
    body = (
      <form onSubmit={submitRestore}>
        <h1 ref={heading} tabIndex={-1}>Type your twelve words.</h1>
        <p className="fr-lead">In order, with a space between each. This brings back your identity on this computer.</p>
        <label className="fr-field" htmlFor="fr-restore">Your twelve words</label>
        <textarea
          id="fr-restore"
          className="fr-input fr-area"
          rows={3}
          value={restoreText}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          onChange={(e) => setRestoreText(e.target.value)}
          autoFocus
        />
        {askPassphrase ? (
          <div className="fr-pass">
            <label className="fr-field" htmlFor="fr-rpass">Passphrase</label>
            <input
              id="fr-rpass"
              type="password"
              className="fr-input"
              value={passphrase}
              autoComplete="current-password"
              onChange={(e) => setPassphrase(e.target.value)}
            />
          </div>
        ) : (
          <p className="fr-more">
            <button type="button" className="fr-link" onClick={() => setAskPassphrase(true)}>I also set a passphrase</button>
          </p>
        )}
        <p className="fr-error" role="alert">{error ?? ''}</p>
        <div className="fr-actions">
          <button type="submit" className="fr-btn fr-main" disabled={busy || !restoreText.trim()}>
            {busy ? <LoaderIcon size={18} className="spin" /> : null}
            Restore my identity
          </button>
          <button type="button" className="fr-back" onClick={() => go('welcome')} disabled={busy}>Back</button>
        </div>
      </form>
    );
  }

  return (
    <div className="fr" onKeyDown={onKeyDown}>
      <aside className="fr-rail">
        <div className="fr-brand">
          <BrandMark size={40} />
          PrivCord
        </div>
        <ol className="fr-steps" aria-label="Setup">
          {steps.map((s, i) => (
            <li key={s.id} className={i < at ? 'done' : undefined} aria-current={i === at ? 'step' : undefined}>
              <span className="fr-dot" aria-hidden="true">{i < at ? <CheckIcon size={12} /> : null}</span>
              {s.label}
            </li>
          ))}
        </ol>
        <p className="fr-note">No account, no phone number. Your chats live on your devices.</p>
      </aside>
      <main className="fr-main-col">
        <section className="fr-panel" key={step}>{body}</section>
      </main>
    </div>
  );
}
