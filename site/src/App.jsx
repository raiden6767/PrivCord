import Gallery, { CHAT_PREVIEWS, openShot } from './Gallery.jsx';
import StepStack from './StepStack.jsx';
import { Icon, P, FEATURES, STEPS, FAQ, COMPARE } from './data.jsx';
import { ArchitecturePage } from './Architecture.jsx';
import { ChangelogPage } from './Changelog.jsx';
import { ServerPage } from './Server.jsx';
import { FeaturesPage, HowPage, ComparePage, FaqPage, DownloadPage, DownloadOptions, AboutPage, DonatePage } from './Pages.jsx';
import { createContext, useContext, useEffect, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import DotGrid from './rb/DotGrid.jsx';
import ScrollVelocity from './rb/ScrollVelocity.jsx';
import { Film } from './Film.jsx';
import ScrollFloat from './rb/ScrollFloat.jsx';
import SpotlightCard from './rb/SpotlightCard.jsx';
import ClickSpark from './rb/ClickSpark.jsx';
import AnimatedContent from './rb/AnimatedContent.jsx';
import FadeContent from './rb/FadeContent.jsx';

const REPO = import.meta.env.DEV ? 'https://github.com/raiden6767/PrivCord' : 'https://github.com/__REPO__';
function useReducedMotion() {
  const [r, setR] = useState(() => typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches);
  useEffect(() => {
    const m = matchMedia('(prefers-reduced-motion: reduce)');
    const f = () => setR(m.matches);
    m.addEventListener('change', f);
    return () => m.removeEventListener('change', f);
  }, []);
  return r;
}

/** Pauses a canvas background while it is off screen. */
function useOnScreen(ref, page) {
  const [on, setOn] = useState(() => typeof IntersectionObserver !== 'function');
  useEffect(() => {
    if (!ref.current || typeof IntersectionObserver !== 'function') return;
    const io = new IntersectionObserver(([e]) => setOn(e.isIntersecting), { rootMargin: '120px' });
    io.observe(ref.current);
    return () => io.disconnect();
  }, [ref, page]);
  return on;
}

const NAV = [['features', 'Features'], ['how', 'How it works'], ['architecture', 'Architecture'], ['server', 'Server'], ['compare', 'Compare'], ['changelog', 'Changelog'], ['faq', 'FAQ'], ['about', 'About'], ['donate', 'Donate']];
const TITLES = { home: 'PrivCord: private encrypted messenger with no phone number or account', features: 'Features: PrivCord', how: 'How it works: PrivCord', architecture: 'Architecture: how PrivCord is built', server: 'Run your own PrivCord server', compare: 'How PrivCord compares', faq: 'Questions people ask: PrivCord', changelog: 'Changelog: what changed in PrivCord', download: 'Get PrivCord for Android, Windows, and Linux', about: 'About the maker: PrivCord', donate: 'Support PrivCord: donate' };
// Real addresses: /features/, /how/, ... Each is also a pre-built HTML file (scripts/pages.mjs), so a link, a refresh or a search
// engine lands on the right page; inside the site, clicks switch pages without reloading. ROOT is wherever the site lives
// (the domain root, or /PrivCord/ on a project page), worked out from the address we were opened at.
const PAGES = Object.keys(TITLES);
const locate = () => {
  const parts = location.pathname.split('/').filter(Boolean);
  const last = parts[parts.length - 1];
  const route = PAGES.includes(last) && last !== 'home' ? last : 'home';
  const rootParts = route === 'home' ? parts : parts.slice(0, -1);
  return { route, root: `/${rootParts.join('/')}${rootParts.length ? '/' : ''}` };
};
const { route: FIRST, root: ROOT } = locate();
const asset = (n) => `${ROOT}assets/${n}`;
const hrefOf = (to) => (to === 'home' ? ROOT : `${ROOT}${to}/`);
// Old hash links (#faq, #/faq) from before pages had addresses still land on the right page.
const hashPage = () => {
  const h = location.hash.replace(/^#\/?/, '');
  return h === 'top' ? 'home' : h === 'screens' ? 'server' : TITLES[h] ? h : null;
};
function usePage() {
  const [route, setRoute] = useState(() => hashPage() || FIRST);
  useEffect(() => {
    const fromHash = () => {
      const legacy = hashPage();
      if (legacy) history.replaceState(null, '', hrefOf(legacy));
    };
    fromHash();
    // Switching page cross-fades with the browser's View Transitions where they exist (the header stays put); other browsers
    // get the CSS entrance on .page. Reduced motion switches instantly.
    const on = () => {
      const next = locate().route;
      const animate = typeof document.startViewTransition === 'function' && !matchMedia('(prefers-reduced-motion: reduce)').matches;
      if (!animate) { setRoute(next); return; }
      document.documentElement.classList.add('vt');
      const t = document.startViewTransition(() => {
        flushSync(() => setRoute(next));
        window.scrollTo({ top: 0, behavior: 'instant' });
      });
      t.finished.finally(() => document.documentElement.classList.remove('vt'));
    };
    const onHash = () => { fromHash(); on(); };
    addEventListener('popstate', on);
    addEventListener('hashchange', onHash);
    return () => { removeEventListener('popstate', on); removeEventListener('hashchange', onHash); };
  }, []);
  return route;
}
/** An ordinary link to a real address; a plain left click switches page in place. */
function Go({ to, children, ...p }) {
  const click = (e) => {
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    e.preventDefault();
    if (hrefOf(to) !== location.pathname) history.pushState(null, '', hrefOf(to));
    dispatchEvent(new PopStateEvent('popstate'));
  };
  return <a href={hrefOf(to)} onClick={click} {...p}>{children}</a>;
}

const ReduceCtx = createContext(false);
// Wrappers that render plain content when the visitor asked for reduced motion. They live outside App so they keep their identity.
function Anim({ children, ...p }) {
  return useContext(ReduceCtx) ? <div className={p.className}>{children}</div> : <AnimatedContent {...p}>{children}</AnimatedContent>;
}
function Fade({ children, ...p }) {
  return useContext(ReduceCtx) ? <div className={p.className}>{children}</div> : <FadeContent {...p}>{children}</FadeContent>;
}
const YELLOW = '#ffe500';

export default function App() {
  const reduce = useReducedMotion();
  const route = usePage();
  const mainRef = useRef(null);
  const first = useRef(true);
  useEffect(() => {
    document.title = TITLES[route];
    if (first.current) { first.current = false; return; }
    window.scrollTo({ top: 0, behavior: 'instant' });
    mainRef.current?.focus({ preventScroll: true });
  }, [route]);
  const menu = useRef(null);
  useEffect(() => {
    function dismiss(event) {
      if (!menu.current?.open) return;
      if (event.key === 'Escape') {
        menu.current.open = false;
        menu.current.querySelector('summary').focus();
      } else if (event.type === 'pointerdown' && !menu.current.contains(event.target)) {
        menu.current.open = false;
      }
    }
    document.addEventListener('pointerdown', dismiss);
    document.addEventListener('keydown', dismiss);
    return () => {
      document.removeEventListener('pointerdown', dismiss);
      document.removeEventListener('keydown', dismiss);
    };
  }, []);
  const heroRef = useRef(null);
  const dlRef = useRef(null);
  const heroOn = useOnScreen(heroRef, route);
  const dlOn = useOnScreen(dlRef, route);
  return (
    <ReduceCtx.Provider value={reduce}>
      <ClickSpark sparkColor={YELLOW} sparkCount={10} sparkRadius={26} duration={600} disabled={reduce}>
        <div className="progress" aria-hidden="true" />
        <a className="skip" href="#main">Skip to content</a>

        <header className="top">
          <div className="wrap">
            <Go className="brand" to="home"><img src={asset('icon.png')} alt="" width="30" height="30" />PrivCord</Go>
            <nav className="links" aria-label="Main">
              {NAV.map(([to, t]) => <Go key={to} to={to} aria-current={route === to ? 'page' : undefined}>{t}</Go>)}
              <Go className="btn primary small" to="download">Download</Go>
            </nav>
            <details className="mnav" ref={menu} key={route}>
              <summary aria-label="Menu"><span aria-hidden="true">Menu</span></summary>
              <div className="mnav-panel" onClick={() => { menu.current.open = false; }}>
                {[['home', 'Home'], ...NAV, ['download', 'Download']].map(([to, t]) => <Go key={to} to={to} aria-current={route === to ? 'page' : undefined}>{t}</Go>)}
              </div>
            </details>
          </div>
        </header>

        <main id="main" tabIndex={-1} ref={mainRef}>
          <div className="page" key={route}>
          {route === 'home' && (
            <>
{/* ---------- hero: ink, with a springy dot grid the cursor flicks around ---------- */}
          <section className="hero" id="top" ref={heroRef}>
            {!reduce && (
              <div className="hero-bg" aria-hidden="true">
                <DotGrid dotSize={4} gap={22} baseColor="#2b2b2b" activeColor={YELLOW} proximity={150} shockRadius={340} shockStrength={5} glow={0} paused={!heroOn} />
              </div>
            )}
            <div className="wrap hero-grid">
              <div className="hero-copy">
                <h1 className="display">Private chats.<mark>No sign-up.</mark></h1>
                <p className="lead">Scan a QR code or share six words to start an encrypted chat. No phone number or email required.</p>
                <div className="cta">
                  <Go className="btn primary" to="download">Download PrivCord</Go>
                  <Film asset={asset} />
                </div>
                <ul className="hero-platforms" aria-label="Available platforms">
                  <li><button type="button" aria-label="Find Android downloads" onClick={() => document.getElementById("get-Android").focus()}><Icon d={P.ph} />Android</button></li>
                  <li><button type="button" aria-label="Find Windows downloads" onClick={() => document.getElementById("get-Windows").focus()}><Icon d={P.mon} />Windows</button></li>
                  <li><button type="button" aria-label="Find Linux downloads" onClick={() => document.getElementById("get-Linux").focus()}><Icon d={P.laptop} />Linux</button></li>
                </ul>
              </div>
              <div className="hero-screens">
                <button type="button" className="hero-shot hero-shot-desktop" aria-label="Enlarge the desktop chat screenshot" onClick={(event) => openShot(CHAT_PREVIEWS[0].src, event.currentTarget)}>
                  <img src={asset(CHAT_PREVIEWS[0].src)} width="1280" height="800" alt="" fetchPriority="high" />
                </button>
                <button type="button" className="hero-shot hero-shot-phone" aria-label="Enlarge the compact chat preview" onClick={(event) => openShot(CHAT_PREVIEWS[1].src, event.currentTarget)}>
                  <img src={asset(CHAT_PREVIEWS[1].src)} width="390" height="800" alt="" />
                </button>
              </div>
            </div>
          </section>

{/* ---------- yellow marquee that speeds up and skews with scroll ---------- */}
          <section className="band" aria-label="What PrivCord does not ask of you">
            {reduce ? (
              <ul className="band-static"><li>No phone number</li><li>No account</li><li>No server reading along</li></ul>
            ) : (
              <ScrollVelocity texts={['NO PHONE NUMBER • NO ACCOUNT •', 'NO SERVER READING ALONG • NO TRACKING •']} velocity={60} className="vel" numCopies={5} skewWithVelocity={4} outlineAlternate />
            )}
          </section>

{/* ---------- statement on paper ---------- */}
          <section className="statement">
            <div className="wrap narrow">
              <p className="big">Your device encrypts each message before it leaves. Even when a relay helps deliver it, the relay can’t read it.</p>
              <Go className="more" to="how">How messages travel →</Go>
            </div>
          </section>

{/* ---------- features ---------- */}
          <section id="features" className="features">
            <div className="wrap">
              <div className="sec-head">
                {reduce ? <h2>Inside PrivCord</h2> : <ScrollFloat containerClassName="sf" textClassName="sf-text" splitBy="words" stagger={0.06}>Inside PrivCord</ScrollFloat>}
                <p className="sub">Send voice notes, share files and pick up conversations across devices.</p>
              </div>
              <div className="bento">
                {FEATURES.map((f, n) => (
                  <Anim key={f.t} className={`bcell ${f.cls}`} distance={70} direction="vertical" duration={0.9} delay={(n % 3) * 0.08} scale={0.96} blur={6}>
                    <SpotlightCard className="fcard" spotlightColor="rgba(255, 229, 0, 0.2)" spotlightSize={260} intensity={0.25} theme="dark">
                      <h3><Icon d={P[f.i]} />{f.t}{f.tag ? <span className="tag">{f.tag}</span> : null}</h3>
                      <p>{f.p}</p>
                    </SpotlightCard>
                  </Anim>
                ))}
              </div>
              <p className="more-row"><Go className="more" to="features">See every feature in detail →</Go></p>
            </div>
          </section>

{/* ---------- how it works: sticky stacking cards on paper ---------- */}
          <section id="how" className="how">
            <div className="wrap how-grid">
              <div className="how-lhs">
                <h2>Up and running in three steps</h2>
                <p className="sub">No sign-up form. Your identity is made on your device.</p>
              </div>
              <StepStack
                steps={STEPS}
                intro={<><h2>Up and running in three steps</h2><p className="sub">No sign-up form. Your identity is made on your device.</p></>}
                more={<Go className="more" to="how">How it works, in detail →</Go>}
              />
            </div>
          </section>

          <Gallery asset={asset} bare shots={CHAT_PREVIEWS} />

{/* ---------- compare (paper) ---------- */}
          <section id="compare" className="compare">
            <div className="wrap">
              <h2>How PrivCord compares</h2>
              <p className="sub">A short, good-faith summary. It can go out of date, so check each project for its current state.</p>
              <Fade blur duration={1} className="tablewrap-wrap">
                <div className="tablewrap">
                  <table>
                    <thead><tr><th></th><th>PrivCord</th><th>Signal</th><th>Session</th><th>Briar</th></tr></thead>
                    <tbody>{COMPARE.map((r) => <tr key={r[0]}>{r.map((c, i) => <td key={i}>{c}</td>)}</tr>)}</tbody>
                  </table>
                </div>
              </Fade>
              <p className="fine">PrivCord is a young project by one maintainer. If you need a battle-tested, audited messenger today, use one of the audited ones.</p>
              <p className="more-row"><Go className="more" to="compare">The full comparison →</Go></p>
            </div>
          </section>

{/* ---------- faq ---------- */}
          <section id="faq" className="faq-sec">
            <div className="wrap">
              <h2>Questions people ask</h2>
              <div className="faq">
                {FAQ.slice(0, 5).map(([q, a], n) => (
                  <Anim key={q} distance={30} duration={0.6} delay={Math.min(n, 3) * 0.05}>
                    <details><summary>{q}</summary><p>{a}</p></details>
                  </Anim>
                ))}
              </div>
              <p className="more-row"><Go className="more" to="faq">All questions →</Go></p>
            </div>
          </section>

          <section id="download" className="download" ref={dlRef}>
            {!reduce && <div className="dl-bg" aria-hidden="true"><DotGrid dotSize={4} gap={22} baseColor="#2b2b2b" activeColor={YELLOW} proximity={150} shockRadius={340} shockStrength={5} glow={0} paused={!dlOn} /></div>}
            <div className="wrap">
              <h2>Get PrivCord</h2>
              <DownloadOptions repo={REPO} active={dlOn} />
              <p className="more-row"><Go className="more" to="download">Install notes →</Go></p>
            </div>
          </section>
            </>
          )}
          {route === 'features' && <FeaturesPage Go={Go} />}
          {route === 'how' && <HowPage Go={Go} />}
          {route === 'architecture' && <ArchitecturePage Go={Go} repo={REPO} />}
          {route === 'server' && <ServerPage Go={Go} repo={REPO} />}
          {route === 'compare' && <ComparePage Go={Go} />}
          {route === 'faq' && <FaqPage Go={Go} />}
          {route === 'changelog' && <ChangelogPage Go={Go} />}
          {route === 'download' && <DownloadPage Go={Go} repo={REPO} reduce={reduce} dlRef={dlRef} dlOn={dlOn} />}
          {route === 'about' && <AboutPage Go={Go} repo={REPO} />}
          {route === 'donate' && <DonatePage Go={Go} />}
          </div>
        </main>

        <footer>
          <div className="wrap foot">
            <div>© 2026 PrivCord · <a href={`${REPO}/blob/main/LICENSE`}>PC-NC licence (source-available)</a> · Fonts: Bricolage Grotesque, Figtree (OFL)</div>
            <nav aria-label="Footer">
              <a href={REPO}>GitHub</a>
              <a href={`${REPO}/blob/main/SECURITY.md`}>Security</a>
              <a href={`${REPO}/blob/main/docs/KNOWN_LIMITATIONS.md`}>Known limitations</a>
              <a href={`${REPO}/issues`}>Report an issue</a>
            </nav>
          </div>
        </footer>
      </ClickSpark>
    </ReduceCtx.Provider>
  );
}
