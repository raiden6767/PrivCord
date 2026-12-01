import { useCallback, useEffect, useState } from 'react';
import { useChatEngine } from './hooks/useChatEngine';
import { LockScreen } from './components/LockScreen';
import { RELOCK_AFTER_MS, isLockEnabled } from './lib/appLock';
import { useSettings } from './hooks/useSettings';
import { ChatLayout } from './components/ChatLayout';
import { RecoveryDialog } from './components/RecoveryDialogs';
import { BrandMark } from './components/Avatar';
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

  if (needsIdentity) {
    return (
      <>
      <main className="loading-page">
        <div className="splash">
          <BrandMark size={72} />
          <h1>PrivCord</h1>
          <p className="muted">Create your private identity to begin.</p>
        </div>
        <RecoveryDialog
          open={!linking}
          required
          mode="backup"
          onClose={() => undefined}
          onIdentityReady={reload}
          onLinkDevice={engine?.joinDeviceLink ? () => setLinking(true) : undefined}
        />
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
      </main>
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
