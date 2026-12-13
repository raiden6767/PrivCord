import { useCallback, useEffect, useState } from 'react';
import { useChatEngine } from './hooks/useChatEngine';
import { LockScreen } from './components/LockScreen';
import { RELOCK_AFTER_MS, isLockEnabled } from './lib/appLock';
import { useSettings } from './hooks/useSettings';
import { BrandMark } from './components/Avatar';
import { ChatLayout } from './components/ChatLayout';
import { FirstRun } from './components/FirstRun';
import { DeviceLinkDialog } from './components/DeviceLinkDialog';
import { UpdateBanner } from './components/UpdateControl';

export default function App() {
  const { settings, update } = useSettings();
  const { state, engine, fatal, needsIdentity, reload } = useChatEngine();
  const [locked, setLocked] = useState(() => isLockEnabled());
  const [linking, setLinking] = useState(false);
  const unlocked = useCallback(() => setLocked(false), []);

  // Lock again when the window has been out of sight for a while, and on request (Settings > Security).
  useEffect(() => {
    let hiddenAt = 0;
    const onVisibility = () => {
      if (document.visibilityState === 'hidden') hiddenAt = Date.now();
      else if (hiddenAt && Date.now() - hiddenAt > RELOCK_AFTER_MS && isLockEnabled()) setLocked(true);
    };
    const onLockNow = () => {
      if (isLockEnabled()) setLocked(true);
    };
    document.addEventListener('visibilitychange', onVisibility);
    window.addEventListener('privcord:lock', onLockNow);
    return () => {
      document.removeEventListener('visibilitychange', onVisibility);
      window.removeEventListener('privcord:lock', onLockNow);
    };
  }, []);

  // On every screen, the setup pages and the lock screen included: a person who has not finished setting up still gets told
  // there is a newer build (an old install is the likeliest one to have a bug a new build fixed).
  const updateNotice = <UpdateBanner settings={settings} updateSettings={update} />;

  // Run in parallel with engine startup, including first run and locked launches.
  const [opening, setOpening] = useState(() => !window.matchMedia?.('(prefers-reduced-motion: reduce)').matches);
  useEffect(() => {
    if (!opening) return;
    const timer = window.setTimeout(() => setOpening(false), 2150);
    return () => window.clearTimeout(timer);
  }, [opening]);

  if (opening && !fatal && state?.phase !== 'error') {
    return (
      <main className="loading-page" aria-label="Opening PrivCord">
        <div className="launch-mark" aria-hidden="true">
          <BrandMark size={144} />
          <svg viewBox="0 0 256 256" width="144" height="144">
            <rect x="121" y="94" width="37" height="18" fill="#111315" />
            <g fill="#ffd33c">
              <circle cx="131" cy="103" r="4.8" />
              <circle cx="148.5" cy="103" r="4.8" />
            </g>
          </svg>
        </div>
      </main>
    );
  }

  if (needsIdentity) {
    return (
      <>
      <FirstRun settings={settings} updateSettings={update} onIdentityReady={reload} onLinkDevice={engine?.joinDeviceLink ? () => setLinking(true) : undefined} />
      <DeviceLinkDialog
        open={linking}
        mode="join"
        engine={engine}
        state={state}
        onClose={() => setLinking(false)}
        onLinked={() => {
          setLinking(false);
          reload();
        }}
      />
      {updateNotice}
      </>
    );
  }

  return (
    <>
      <ChatLayout
        state={state}
        engine={engine}
        settings={settings}
        updateSettings={update}
        fatal={fatal}
        locked={locked}
      />
      {locked ? <LockScreen onUnlocked={unlocked} /> : null}
      {updateNotice}
    </>
  );
}
