import { refresh, needsRefresh } from './myServer';
import { fetchSavedServer, loadMyServers, saveMyServers, serverDiscoveryAllowed, serverInfo, setServerInfo } from './network';

/** Asks every saved server for what it offers when that is due. Returns whether anything changed. */
export async function refreshMyServers(force = false, onResult?: () => void): Promise<boolean> {
  if (!serverDiscoveryAllowed()) return false;
  // The saved list is capped. Publish each result as it arrives so a slow endpoint cannot block another route.
  const results = await Promise.all(loadMyServers().map(async (saved) => {
    const before = serverInfo(saved.base);
    if (!force && !needsRefresh(before)) return false;
    const info = await refresh(saved, before, fetchSavedServer);
    if (!serverDiscoveryAllowed()) return false;
    const entries = loadMyServers();
    const current = entries.find((s) => s.base === saved.base);
    if (!current || current.token !== saved.token || current.key !== saved.key
        || current.capabilitiesRequired !== saved.capabilitiesRequired) return false;
    setServerInfo(saved.base, info);
    // A server added before it had an identity (or by an older app) is pinned the first time it proves one.
    const key = info.identity?.key;
    if (!info.error && key && (!saved.key || (info.capabilitiesVerified && !saved.capabilitiesRequired))) {
      saveMyServers(entries.map((s) => s.base === saved.base
        ? { ...s, key, ...(info.capabilitiesVerified ? { capabilitiesRequired: true } : {}) } : s));
    }
    onResult?.();
    return true;
  }));
  return results.some(Boolean);
}

/** Looks now and then every few minutes; `onChange` runs after a new answer so the engine can pick it up. */
export function watchMyServers(onChange: () => void): () => void {
  let stopped = false;
  let running = false;
  const tick = async (force = false) => {
    // One look at a time (a slow server), and none that lands after the watch ended goes to the engine it was for.
    if (stopped || running) return;
    running = true;
    try {
      await refreshMyServers(force, () => {
        if (!stopped) onChange();
      });
    } finally {
      running = false;
    }
  };
  void tick();
  const id = setInterval(() => void tick(), 5 * 60_000);
  const online = () => void tick(true);
  window.addEventListener('online', online);
  return () => {
    stopped = true;
    clearInterval(id);
    window.removeEventListener('online', online);
  };
}
