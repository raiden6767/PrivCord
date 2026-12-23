import { useRef, useState } from 'react';
import { Head, Next, PageBackdrop } from './Pages.jsx';
import { Icon, P } from './data.jsx';

const platforms = {
  linux: ['Linux x86-64', 'privcord-server-linux-x86_64'],
  'linux-arm64': ['Linux ARM64 (aarch64)', 'privcord-server-linux-aarch64'],
  windows: ['Windows x86-64', 'privcord-server-windows-x86_64.exe'],
  macos: ['macOS Apple silicon', 'privcord-server-macos-arm64'],
};

function CodeBlock({ label, children }) {
  const code = useRef(null);
  const [status, setStatus] = useState('');

  async function copy() {
    try {
      await navigator.clipboard.writeText(children);
      setStatus('Copied');
    } catch {
      if (!code.current?.isConnected) return;
      const selection = window.getSelection();
      if (!selection) return;
      const range = document.createRange();
      range.selectNodeContents(code.current);
      selection.removeAllRanges();
      selection.addRange(range);
      setStatus('Selected. Use your device’s copy shortcut.');
    }
  }

  return (
    <div className="server-code">
      <div className="server-code-top">
        <span>{label}</span>
        <button className="btn ghost small server-copy" type="button" aria-label={`Copy ${label}`} onClick={copy}>Copy</button>
      </div>
      <pre tabIndex={0} aria-label={label}><code ref={code}>{children}</code></pre>
      <div role="status" className="server-copy-status">{status}</div>
    </div>
  );
}

function SetupStep({ number, title, children }) {
  return (
    <li>
      <b aria-hidden="true">{number}</b>
      <h3>{title}</h3>
      <div className="server-step-body">{children}</div>
    </li>
  );
}

export function ServerPage({ Go, repo }) {
  const [platform, setPlatform] = useState('linux');
  const [name, file] = platforms[platform];
  const base = `${repo}/releases/download/Server`;
  const windows = platform === 'windows';
  const cmd = windows ? `.\\${file}` : `./${file}`;
  const download = windows
    ? `mkdir privcord-server\ncd privcord-server\ncurl.exe --fail --location --output ${file} ${base}/${file}`
    : `mkdir -p privcord-server\ncd privcord-server\ncurl -fL -o ${file} ${base}/${file}\nchmod +x ${file}`;

  return (
    <div className="server-page page-with-backdrop">
      <PageBackdrop />
      <Head eyebrow="Self-hosting" title="Run your own PrivCord server" lead="Keep offline delivery on a server you control. Add call and file relaying if your devices have trouble connecting directly." />
      <section className="page-sec" aria-labelledby="server-setup">
        <div className="wrap">
          <h2 className="group-h" id="server-setup"><Icon d={P.mon} />Set up your server</h2>
          <ol className="longsteps server-steps" role="list">
            <SetupStep number={1} title="Download the server">
              <p>Run these commands on the computer or VPS that will host PrivCord. For a first run, keep the server on the same machine while you set up access.</p>
              <fieldset className="server-platforms">
                <legend>Host operating system</legend>
                {Object.entries(platforms).map(([key, [label]]) => (
                  <label className="chip" key={key}><input type="radio" name="server-os" value={key} checked={platform === key} onChange={() => setPlatform(key)} /><span>{label}</span></label>
                ))}
              </fieldset>
              <CodeBlock key={file} label={windows ? 'PowerShell download commands' : 'Terminal download commands'}>{download}</CodeBlock>
              <p className="server-links"><a href={`${base}/${file}`}>Download for {name}</a><a href={`${repo}/releases/tag/Server`}>Release and checksums</a></p>
            </SetupStep>

            <SetupStep number={2} title="Create the configuration">
              <CodeBlock key={file} label="Initialization command">{`${cmd} init`}</CodeBlock>
              <p>Open <code>privcord-server.toml</code> in a text editor. Update the existing entries under <code>[server]</code> and <code>[admin]</code> as shown here. Leave the other settings in place.</p>
              <CodeBlock label="Local setup settings">{`[server]\nlisten = "127.0.0.1:8787"\n\n[admin]\nenabled = true\nlisten = "127.0.0.1:8788"`}</CodeBlock>
            </SetupStep>

            <SetupStep number={3} title="Start the server and create access">
              <CodeBlock key={file} label="Server startup commands">{`${cmd} doctor\n${cmd} serve`}</CodeBlock>
              <p>Leave the server running. Open <a href="http://127.0.0.1:8788/admin">the local admin panel</a> on the host and enter the one-time setup code printed in the terminal. Save the owner token somewhere private. In <strong>Access</strong>, create a separate token for each person or device.</p>
              <p>If the host is remote, run this from a second terminal on your own computer. Replace <code>your-user@your-server</code> with the SSH login for the host, then open the same admin address locally.</p>
              <CodeBlock label="SSH tunnel command">{'ssh -N -L 8788:127.0.0.1:8788 your-user@your-server'}</CodeBlock>
            </SetupStep>

            <SetupStep number={4} title="Connect your devices">
              <p><strong>On the host:</strong> Test with <code>http://127.0.0.1:8787</code>. In the app, open <strong>Settings → Connection → Use my server</strong>, enter the address and supply an access token.</p>
              <p><strong>Across the internet:</strong> Point a domain at the host and put an HTTPS reverse proxy such as Caddy in front of the loopback relay. Use your own domain in this Caddyfile example and allow ports 80 and 443 for the proxy. Use the resulting <code>https://</code> address in the app.</p>
              <CodeBlock label="Caddyfile example">{`relay.example.com {\n    reverse_proxy 127.0.0.1:8787\n}`}</CodeBlock>
              <p>With Caddy as the only public entry point, set <code>trust_proxy = true</code> under <code>[server]</code> so PrivCord can apply limits per client. Keep ports 8787 and 8788 private. Test with two devices on different networks, then close one app, send it a message and reopen it to check offline delivery.</p>
            </SetupStep>
          </ol>
        </div>
      </section>
      <section className="page-sec" aria-labelledby="server-hosting">
        <div className="wrap">
          <h2 className="group-h" id="server-hosting"><Icon d={P.globe} />Hosting and maintenance</h2>
          <div className="fgrid server-hosting">
            <article className="fcard plain">
              <h3>Hosting from home</h3>
              <p>If your internet provider shares a public address between customers, incoming connections may be blocked. The <code>doctor</code> command checks your setup. A VPS or a private network your devices share can help.</p>
            </article>
            <article className="fcard plain">
              <h3>Optional call and file relay</h3>
              <p>Enable TURN under <code>[turn]</code> for devices that cannot connect directly. TURN needs its own ports, including a UDP port range. Follow the guide before opening them.</p>
              <p><a href={`${repo}/blob/main/crates/privcord-server/README.md#behind-a-router-a-home-connection-or-a-cloud-nat`}>TURN and firewall setup →</a></p>
            </article>
            <article className="fcard plain">
              <h3>Maintain your server</h3>
              <p>The relay handles encrypted messages and can see connection addresses and timing. Keep access tokens private and back up your data directory and configuration.</p>
              <p><a href={`${repo}/blob/main/crates/privcord-server/README.md`}>Full server guide →</a></p>
            </article>
          </div>
        </div>
      </section>
      <Next Go={Go} items={[['download', 'Get the app'], ['how', 'How it works'], ['faq', 'Questions']]} />
    </div>
  );
}
