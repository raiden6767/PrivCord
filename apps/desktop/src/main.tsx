import { createRoot } from 'react-dom/client';
import { applySettings, loadSettings } from './lib/settings';
import { loadSealedSettings } from './lib/sealedSettings';
import './styles.css';
import './look.css';
import './polish.css';
import './wow.css';
import './chatlist.css';
import { installSpotlight } from './lib/spotlight';

const container = document.getElementById('root');
if (!container) throw new Error('Missing root element.');

// The Ctrl+Alt+D popup talks to the host's engine and only loads its own screen.
const screen = new URLSearchParams(location.search).has('quick')
  ? import('./components/QuickSend').then(({ QuickSend }) => QuickSend)
  : Promise.all([
    import('./App'),
    import('./lib/network').then(({ loadTorMode }) => loadTorMode()),
  ]).then(([{ default: App }]) => App);

// The settings come from the shell's encrypted file: they are read before anything is drawn.
void Promise.all([loadSealedSettings(), screen]).then(([, Screen]) => {
  applySettings(loadSettings());
  installSpotlight();
  createRoot(container).render(<Screen />);
});
