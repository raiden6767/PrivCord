import React from 'react';
import {AbsoluteFill, Img, Sequence, interpolate, spring, staticFile, useCurrentFrame} from 'remotion';
import tlj from '../public/timeline_long.json';
import {theme, W, H, FPS} from './theme';
import {words, fr, Line} from './time';
import {Fonts, Words, Shot, Chip, ease, clamp, c} from './Film';

type LL = Line & {len: number; mood: string};
const LINES = tlj.lines as LL[]; const TOTAL = tlj.total;
const wt = (l: Line, i: number) => words(l)[i].t;
const pop = (f: number, at: number) => spring({frame: f - at, fps: FPS, config: theme.spring.snappy});
type P = {l: LL};
const rel = (l: Line, i: number) => (wt(l, i) - l.start) * FPS; // frame (within scene) when word i is spoken
const Lock: React.FC<{s?: number; col?: string}> = ({s = 30, col = c.ink}) => <svg width={s} height={s} viewBox="0 0 24 24" fill="none" stroke={col} strokeWidth="2.4"><rect x="5" y="11" width="14" height="9" rx="2" /><path d="M8 11V8a4 4 0 0 1 8 0v3" /></svg>;
const Phone: React.FC<{x: number; y: number; w?: number; lit?: boolean; label?: string}> = ({x, y, w = 190, lit, label}) => (
  <div style={{position: 'absolute', left: x, top: y, width: w, height: w * 2, borderRadius: 34, border: `6px solid ${c.ink}`, background: lit ? c.yellow : c.bone, display: 'flex', alignItems: 'flex-end', justifyContent: 'center', paddingBottom: 18, fontFamily: theme.text, fontWeight: 700, fontSize: 26, color: c.ink}}>{label}</div>
);
const Bubble: React.FC<{x: number; y: number; o?: number; s?: number}> = ({x, y, o = 1, s = 1}) => (
  <div style={{position: 'absolute', left: x, top: y, width: 84 * s, height: 84 * s, borderRadius: 42 * s, background: c.yellow, border: `4px solid ${c.ink}`, opacity: o, display: 'flex', alignItems: 'center', justifyContent: 'center'}}><Lock s={36 * s} /></div>
);
const Server: React.FC<{x: number; y: number; label: string; o?: number; dark?: boolean}> = ({x, y, label, o = 1, dark}) => (
  <div style={{position: 'absolute', left: x, top: y, width: 300, opacity: o}}>
    <div style={{background: c.ink, borderRadius: 16, padding: 24, height: 250}}>{[0, 1, 2].map((i) => <div key={i} style={{height: 52, marginBottom: 16, borderRadius: 10, border: '1px solid rgba(243,240,232,0.35)', position: 'relative'}}><div style={{position: 'absolute', right: 16, top: 20, width: 12, height: 12, borderRadius: 6, background: i === 1 ? c.yellow : 'rgba(243,240,232,0.35)'}} /></div>)}</div>
    <div style={{textAlign: 'center', marginTop: 16, fontFamily: theme.text, fontWeight: 700, fontSize: 32, color: dark ? c.bone : c.ink}}>{label}</div>
  </div>
);

/* ---- scenes ---- */
const H1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); return <AbsoluteFill style={{padding: '0 140px', justifyContent: 'center'}}><div style={{width: 30 * ease(f, 0, 10), height: 30 * ease(f, 0, 10), borderRadius: 15, background: c.yellow, marginBottom: 40}} /><Words l={l} t0={l.start} size={250} /></AbsoluteFill>; };
const H2: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const p = pop(f, 2); return <AbsoluteFill style={{background: c.yellow, alignItems: 'center', justifyContent: 'center'}}><div style={{fontFamily: theme.display, fontWeight: 800, fontSize: 290, lineHeight: 0.95, textAlign: 'center', letterSpacing: -10, color: c.ink, transform: `scale(${1.5 - 0.5 * p})`, opacity: Math.min(1, p * 2)}}>Nobody<br />else's.</div></AbsoluteFill>; };
const T1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const p = pop(f, 1); const r = ease(f, 0, 20); return <AbsoluteFill style={{alignItems: 'center', justifyContent: 'center'}}>
  {[0, 1].map((i) => <div key={i} style={{position: 'absolute', width: 300 + r * 900 * (i + 1) * .6, height: 300 + r * 900 * (i + 1) * .6, borderRadius: '50%', border: `3px solid ${c.yellow}`, opacity: (1 - r) * .7}} />)}
  <div style={{textAlign: 'center', transform: `scale(${0.7 + 0.3 * p})`, opacity: Math.min(1, p * 2)}}><Img src={staticFile('icon.png')} style={{width: 220, height: 220, borderRadius: 50}} /><div style={{fontFamily: theme.display, fontWeight: 800, fontSize: 230, letterSpacing: -8, color: c.bone, lineHeight: 1.05}}>PrivCord</div></div></AbsoluteFill>; };
const T2: React.FC<P> = ({l}) => <AbsoluteFill><Shot src="shots/desk-maya-5.png" w={1100} x={780} y={190} ar={1100 / 700} z={[1.05, 1.2]} focus={[0.8, 0.3]} rise={120} /><div style={{position: 'absolute', left: 90, top: 190, width: 620}}><Words l={l} t0={l.start} size={84} emph={['private', 'middle']} /></div></AbsoluteFill>;
const P1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const k = ease(f, 14, 70, theme.ease.inOut); return <AbsoluteFill style={{background: c.bone}}>
  <div style={{position: 'absolute', left: 120, top: 80, width: 1700, color: c.ink}}><Words l={l} t0={l.start} size={78} color={c.ink} hot={c.ink} /></div>
  <Phone x={160} y={440} label="You" /><Phone x={1570} y={440} label="Friend" /><Server x={810} y={470} label="Someone else's server" o={ease(f, 6, 18)} />
  <Bubble x={300 + k * 1180} y={620 + Math.sin(k * 6) * 10} o={k > 0 && k < 1 ? 1 : 0} /></AbsoluteFill>; };
const P2: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const fall = ease(f, 4, 18, (x) => x * x); const line = ease(f, 14, 32, theme.ease.inOut); const b = (f % 40) / 40; return <AbsoluteFill>
  <div style={{position: 'absolute', left: 120, top: 80, width: 1700}}><Words l={l} t0={l.start} size={78} emph={['straight']} /></div>
  <Phone x={160} y={440} label="You" lit /><Phone x={1570} y={440} label="Friend" lit /><Server x={810} y={470 + fall * 700} label="" o={1 - fall} dark />
  <div style={{position: 'absolute', left: 380, top: 646, height: 10, width: 1160 * line, background: c.yellow, borderRadius: 5}} />
  <Bubble x={380 + b * 1080} y={607} o={line > 0.95 ? 1 : 0} /></AbsoluteFill>; };
const S1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const run = ease(f, 20, 60, theme.ease.inOut); return <AbsoluteFill>
  <Shot src="shots/phone-chat.png" w={440} x={150} y={110} ar={420 / 860} z={[1, 1.06]} focus={[0.5, 0.3]} />
  <Shot src="shots/desk-maya-5.png" w={1000} x={800} y={500} ar={1000 / 560} z={[1.4, 1.6]} focus={[0.75, 0.3]} enter={6} />
  <div style={{position: 'absolute', left: 700, top: 100, width: 1100}}><Words l={l} t0={l.start} size={70} emph={['encrypted', 'only']} /></div>
  <div style={{position: 'absolute', left: 620 + run * 280, top: 720 - run * 60, opacity: run > 0 && run < 1 ? 1 : 0}}><Bubble x={0} y={0} /></div></AbsoluteFill>; };
const A1: React.FC<P> = ({l}) => <AbsoluteFill><Shot src="shots/add-friend.png" w={1180} x={90} y={110} ar={1180 / 760} z={[1.5, 1.9]} focus={[0.27, 0.32]} rise={100} /><div style={{position: 'absolute', left: 1330, top: 220, width: 520}}><Words l={l} t0={l.start} size={74} emph={['qr']} /></div></AbsoluteFill>;
const A2: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const ws = ['apple', 'river', 'stone', 'cloud', 'maple', 'quiet']; return <AbsoluteFill style={{background: c.yellow, padding: '0 140px', justifyContent: 'center'}}>
  <div style={{fontFamily: theme.display, fontWeight: 800, fontSize: 120, letterSpacing: -4, color: c.ink, marginBottom: 50}}>Six words.</div>
  <div style={{display: 'flex', flexWrap: 'wrap', gap: 22}}>{ws.map((w, i) => { const p = pop(f, 6 + i * 4); return <div key={w} style={{fontFamily: theme.display, fontWeight: 800, fontSize: 110, color: c.yellow, background: c.ink, borderRadius: 16, padding: '10px 36px', transform: `scale(${0.7 + 0.3 * p}) rotate(${(1 - p) * -6}deg)`, opacity: Math.min(1, p * 2)}}>{w}</div>; })}</div></AbsoluteFill>; };
const N: React.FC<P & {n: number}> = ({n}) => { const f = useCurrentFrame(); const rows = ['Phone number', 'Account', 'A server that reads']; return <AbsoluteFill style={{background: c.bone, padding: '0 140px', justifyContent: 'center'}}>
  <div style={{fontFamily: theme.text, fontWeight: 700, fontSize: 34, color: c.ink, marginBottom: 36, letterSpacing: 2, textTransform: 'uppercase'}}>What PrivCord does not need</div>
  {rows.map((r, i) => { if (i > n) return <div key={r} style={{height: 196}} />; const p = i < n ? 1 : pop(f, 1); const sk = i < n ? 1 : ease(f, 8, 16); return <div key={r} style={{position: 'relative', alignSelf: 'flex-start', marginBottom: 26, fontFamily: theme.display, fontWeight: 800, fontSize: 170, lineHeight: 1, letterSpacing: -5, color: c.ink, transform: `translateX(${(1 - p) * -90}px)`, opacity: Math.min(1, p * 2)}}>{r}<div style={{position: 'absolute', left: -10, top: '54%', height: 14, width: `calc(${sk * 100}% + 20px)`, background: c.yellow, borderRadius: 4}} /></div>; })}</AbsoluteFill>; };
const C1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const k = Math.min(4, Math.floor(f / 7)); return <AbsoluteFill>
  <div style={{position: 'absolute', left: 740, top: 150, width: 1100, height: 740, borderRadius: 16, overflow: 'hidden', border: `1px solid ${c.line}`}}><Img src={staticFile(`shots/desk-maya-${k + 1}.png`)} style={{width: '100%', height: '100%', objectFit: 'cover', transformOrigin: '80% 30%', transform: `scale(${1.1 + f * 0.003})`}} /></div>
  <div style={{position: 'absolute', left: 90, top: 330, width: 620}}><Words l={l} t0={l.start} size={130} emph={['talk.']} /></div></AbsoluteFill>; };
const Tile: React.FC<{at: number; x: number; label: string; icon: React.ReactNode; dark?: boolean}> = ({at, x, label, icon}) => { const f = useCurrentFrame(); const p = pop(f, at); return <div style={{position: 'absolute', left: x, top: 350, width: 520, height: 520, borderRadius: 16, background: c.card, border: `1px solid ${c.line}`, display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center', gap: 36, transform: `translateY(${(1 - p) * 120}px) scale(${0.9 + 0.1 * p})`, opacity: Math.min(1, p * 2)}}>{icon}<div style={{fontFamily: theme.display, fontWeight: 800, fontSize: 80, letterSpacing: -2, color: c.bone}}>{label}</div></div>; };
const ic = (d: React.ReactNode) => <svg width="170" height="170" viewBox="0 0 24 24" fill="none" stroke={c.yellow} strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">{d}</svg>;
const X1: React.FC<P> = ({l}) => <AbsoluteFill>
  <div style={{position: 'absolute', left: 140, top: 110, width: 1600}}><Words l={l} t0={l.start} size={86} emph={['voice', 'photos.', 'reactions.']} /></div>
  <Tile at={rel(l, 1) - 6} x={110} label="Voice notes" icon={ic(<><rect x="9" y="3" width="6" height="11" rx="3" /><path d="M5 11a7 7 0 0 0 14 0M12 18v3" /></>)} />
  <Tile at={rel(l, 3) - 6} x={700} label="Photos" icon={ic(<><rect x="3" y="4" width="18" height="16" rx="2" /><circle cx="9" cy="10" r="1.6" /><path d="M21 16l-5-5-8 9" /></>)} />
  <Tile at={rel(l, 4) - 6} x={1290} label="Reactions" icon={ic(<path d="M12 20s-7-4.4-7-10a4 4 0 0 1 7-2.6A4 4 0 0 1 19 10c0 5.6-7 10-7 10z" />)} /></AbsoluteFill>;
const X2: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const st = ['Sent', 'Delivered', 'Read']; return <AbsoluteFill style={{background: c.yellow, padding: '0 140px', justifyContent: 'center'}}>
  <div style={{display: 'flex', gap: 30}}>{st.map((s, i) => { const on = f >= rel(l, i) - 4; const p = pop(f, rel(l, i) - 8); return <div key={s} style={{flex: 1, borderRadius: 16, padding: '70px 40px', background: on ? c.ink : 'transparent', border: `5px solid ${c.ink}`, color: on ? c.yellow : c.ink, fontFamily: theme.display, fontWeight: 800, fontSize: 96, letterSpacing: -3, transform: `scale(${on ? 0.94 + 0.06 * p : 0.94})`}}>{'✓'.repeat(i === 0 ? 1 : 2)}<br />{s}</div>; })}</div></AbsoluteFill>; };
const G1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); return <AbsoluteFill style={{background: c.yellow}}>
  <div style={{position: 'absolute', left: 120, top: 40, fontFamily: theme.display, fontWeight: 800, fontSize: 620, letterSpacing: -24, color: c.ink, lineHeight: 1, transform: `scale(${1 + 0.04 * Math.sin(f / 4)})`}}>10</div>
  <div style={{position: 'absolute', left: 130, top: 700, display: 'flex', gap: 18}}>{Array.from({length: 10}).map((_, i) => { const p = pop(f, 3 + i * 1.5); return <div key={i} style={{width: 70, height: 70, borderRadius: 35, background: c.ink, transform: `scale(${p})`}} />; })}</div>
  <div style={{position: 'absolute', left: 130, top: 840, fontFamily: theme.display, fontWeight: 800, fontSize: 90, letterSpacing: -3, color: c.ink}}>people in a group</div>
  <Shot src="shots/desk-fam.png" w={780} x={1050} y={200} ar={16 / 10} z={[1.05, 1.15]} focus={[0.5, 0.3]} rise={150} /></AbsoluteFill>; };
const D1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const link = ease(f, 8, 30, theme.ease.inOut); return <AbsoluteFill>
  <Shot src="shots/desk-maya-5.png" w={1100} x={90} y={400} ar={16 / 9} z={[1, 1.08]} focus={[0.2, 0.3]} /><Shot src="shots/phone-chat.png" w={400} x={1420} y={300} ar={420 / 860} z={[1, 1.04]} focus={[0.5, 0.2]} enter={5} />
  <div style={{position: 'absolute', left: 90, top: 110, width: 1500}}><Words l={l} t0={l.start} size={74} emph={['laptop', 'phone', 'step.']} /></div>
  <svg style={{position: 'absolute', left: 1200, top: 600, width: 220, height: 40}} viewBox="0 0 220 40"><line x1="0" y1="20" x2={220 * link} y2="20" stroke={c.yellow} strokeWidth="6" strokeLinecap="round" strokeDasharray="2 14" /></svg></AbsoluteFill>; };
const B1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const on = f > 70; const go = ease(f, 74, 104, theme.ease.inOut); const wait = Math.sin(f / 5) * 10; return <AbsoluteFill style={{background: c.bone}}>
  <div style={{position: 'absolute', left: 120, top: 80, width: 1700}}><Words l={l} t0={l.start} size={74} color={c.ink} hot={c.ink} /></div>
  <Phone x={160} y={440} label="You" lit /><Phone x={1570} y={440} label={on ? 'Friend · online' : 'Friend · offline'} lit={on} />
  <Bubble x={380 + go * 1100} y={610 + (go === 0 ? wait : 0)} /><div style={{position: 'absolute', left: 340, top: 730, fontFamily: theme.text, fontWeight: 700, fontSize: 34, color: c.ink, opacity: on ? 0 : 1}}>waiting, sealed…</div></AbsoluteFill>; };
const F1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const p = ease(f, 40, 120, theme.ease.inOut); const cell = (i: number) => (i / 40 < p ? c.yellow : 'rgba(243,240,232,0.12)'); return <AbsoluteFill>
  <div style={{position: 'absolute', left: 140, top: 110, width: 1640}}><Words l={l} t0={l.start} size={72} emph={['two', 'gigabytes,']} /></div>
  <div style={{position: 'absolute', left: 140, top: 560, width: 1640, background: c.card, border: `1px solid ${c.line}`, borderRadius: 16, padding: '44px 54px'}}>
    <div style={{display: 'flex', justifyContent: 'space-between', fontFamily: theme.text, fontWeight: 600, fontSize: 38, color: c.bone}}><span>holiday-video.mov</span><span style={{color: c.yellow}}>{(1.8 * p).toFixed(1)} GB of 1.8 GB</span></div>
    <div style={{display: 'flex', gap: 8, marginTop: 34}}>{Array.from({length: 40}).map((_, i) => <div key={i} style={{flex: 1, height: 64, borderRadius: 8, background: cell(i)}} />)}</div></div></AbsoluteFill>; };
const B2: React.FC<P> = ({l}) => { const f = useCurrentFrame(); return <AbsoluteFill style={{background: c.yellow}}>
  <div style={{position: 'absolute', left: 140, top: 100, width: 1640}}><Words l={l} t0={l.start} size={74} color={c.ink} hot={c.ink} /></div>
  {[0, 1, 2].map((i) => { const r = ((f + i * 14) % 42) / 42; return <div key={i} style={{position: 'absolute', left: 960 - 80 - r * 420, top: 700 - 80 - r * 420, width: 160 + r * 840, height: 160 + r * 840, borderRadius: '50%', border: `6px solid ${c.ink}`, opacity: 1 - r}} />; })}
  <Phone x={540} y={560} w={120} lit label="" /><Phone x={1260} y={560} w={120} lit label="" />
  {['Wi-Fi', 'Bluetooth'].map((t, i) => <div key={t} style={{position: 'absolute', left: i ? 1030 : 640, top: 930, fontFamily: theme.display, fontWeight: 800, fontSize: 70, color: c.ink, transform: `scale(${pop(f, 20 + i * 12)})`}}>{t}</div>)}</AbsoluteFill>; };
const BK: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const n = Math.min(10, Math.floor(Math.max(0, f - 14) / 3)); return <AbsoluteFill>
  <div style={{position: 'absolute', left: 140, top: 130, width: 1640}}><Words l={l} t0={l.start} size={80} emph={['passphrase.']} /></div>
  <div style={{position: 'absolute', left: 140, top: 500, width: 1640, background: c.card, border: `1px solid ${c.line}`, borderRadius: 16, padding: '54px 60px', display: 'flex', alignItems: 'center', gap: 40}}>
    <Lock s={110} col={c.yellow} /><div><div style={{fontFamily: theme.text, fontWeight: 600, fontSize: 34, color: c.dim}}>Backup passphrase</div><div style={{fontFamily: theme.text, fontWeight: 700, fontSize: 96, letterSpacing: 8, color: c.bone}}>{'•'.repeat(n)}<span style={{opacity: f % 14 < 7 ? 1 : 0, color: c.yellow}}>|</span></div></div></div></AbsoluteFill>; };
const DL: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const d = ease(f, 30, 44); return <AbsoluteFill style={{background: c.bone}}>
  <div style={{position: 'absolute', left: 120, top: 100, width: 1700}}><Words l={l} t0={l.start} size={78} color={c.ink} hot={c.ink} /></div>
  {[300, 1000].map((x, i) => <div key={x} style={{position: 'absolute', left: x, top: 520, width: 560, padding: '36px 40px', borderRadius: 16, background: c.yellow, border: `4px solid ${c.ink}`, fontFamily: theme.text, fontWeight: 700, fontSize: 48, color: c.ink, opacity: 1 - d, transform: `scale(${1 - 0.1 * d}) translateY(${d * -30}px)`, filter: `blur(${d * 10}px)`}}>Oops, wrong chat!</div>)}
  <div style={{position: 'absolute', left: 0, right: 0, top: 560, textAlign: 'center', fontFamily: theme.display, fontWeight: 800, fontSize: 110, letterSpacing: -3, color: c.ink, opacity: d, transform: `scale(${0.9 + 0.1 * d})`}}>Gone. For everyone.</div></AbsoluteFill>; };
const V1: React.FC<P> = ({l}) => <AbsoluteFill><Shot src="shots/settings-Appearance.png" w={1100} x={780} y={170} ar={16 / 10} z={[1.0, 1.12]} focus={[0.5, 0.3]} rise={110} /><div style={{position: 'absolute', left: 90, top: 250, width: 620}}><Words l={l} t0={l.start} size={96} emph={['you', 'like.']} /></div></AbsoluteFill>;
const Card: React.FC<{x: number; title: string; sub: string; at: number}> = ({x, title, sub, at}) => { const f = useCurrentFrame(); const p = spring({frame: f - at, fps: FPS, config: theme.spring.smooth}); return <div style={{position: 'absolute', left: x, top: 470, width: 780, height: 380, background: c.card, border: `1px solid ${c.line}`, borderRadius: 16, padding: 54, opacity: Math.min(1, p * 1.5), transform: `translateY(${(1 - p) * 60}px)`}}><div style={{fontFamily: theme.display, fontWeight: 800, fontSize: 84, color: c.yellow, letterSpacing: -2}}>{title}</div><div style={{fontFamily: theme.text, fontSize: 38, color: c.bone, marginTop: 24, lineHeight: 1.35}}>{sub}</div></div>; };
const R1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); return <AbsoluteFill>
  <div style={{position: 'absolute', left: 140, top: 130, width: 1600}}><Words l={l} t0={l.start} size={80} emph={['own', 'server,']} /></div>
  <Card x={140} title="Raspberry Pi" sub="A small self-hosted relay. Tiny, quiet, always on." at={rel(l, 6) - 8} /><Card x={990} title="Old laptop" sub="That drawer laptop makes a fine server." at={rel(l, 10) - 8} />
  <Chip text="You choose where it lives" at={l.start + 2.6} t0={l.start} x={140} y={920} dark /></AbsoluteFill>; };
const R2: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const p = pop(f, 6); return <AbsoluteFill style={{background: c.yellow, alignItems: 'center', justifyContent: 'center'}}><div style={{textAlign: 'center', fontFamily: theme.display, fontWeight: 800, fontSize: 280, lineHeight: 0.95, letterSpacing: -10, color: c.ink, transform: `scale(${1.15 - 0.15 * p})`, opacity: Math.min(1, p * 2)}}>Or none<br />at all.</div></AbsoluteFill>; };
const K1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const p = pop(f, 2); return <AbsoluteFill style={{alignItems: 'center', justifyContent: 'center'}}><svg width="260" height="260" viewBox="0 0 24 24" fill="none" stroke={c.yellow} strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" style={{transform: `scale(${p}) rotate(${(1 - p) * -40}deg)`}}><circle cx="8" cy="15" r="4" /><path d="M11 12l9-9M16 7l3 3M14 9l2 2" /></svg><div style={{marginTop: 30}}><Words l={l} t0={l.start} size={200} emph={['keys.']} align="center" /></div></AbsoluteFill>; };
const O1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); return <AbsoluteFill style={{background: c.yellow, justifyContent: 'center', padding: '0 120px'}}><div style={{display: 'flex', flexDirection: 'column', gap: 20}}>{['Android', 'Windows', 'Linux'].map((t, i) => { const p = pop(f, rel(l, [1, 2, 4][i]) - 10); return <div key={t} style={{fontFamily: theme.display, fontWeight: 800, fontSize: 250, lineHeight: 1, letterSpacing: -9, color: c.ink, transform: `translateX(${(1 - p) * -700}px)`, opacity: Math.min(1, p * 2)}}>{t}</div>; })}</div></AbsoluteFill>; };
const E1: React.FC<P> = ({l}) => { const f = useCurrentFrame(); const p = spring({frame: f, fps: FPS, config: theme.spring.smooth}); const t = ease(f, rel(l, 1) - 4, rel(l, 1) + 8); return <AbsoluteFill style={{background: c.yellow, alignItems: 'center', justifyContent: 'center'}}><div style={{textAlign: 'center', transform: `scale(${0.94 + 0.06 * p})`}}><Img src={staticFile('icon.png')} style={{width: 180, height: 180, borderRadius: 40, marginBottom: 30}} /><div style={{fontFamily: theme.display, fontWeight: 800, fontSize: 250, lineHeight: 1, letterSpacing: -9, color: c.ink}}>PrivCord</div><div style={{fontFamily: theme.display, fontWeight: 600, fontSize: 70, letterSpacing: -2, color: c.ink, marginTop: 16, opacity: t}}>Private by design.</div><div style={{fontFamily: theme.text, fontWeight: 600, fontSize: 34, color: c.ink, marginTop: 40, opacity: ease(f, 70, 84)}}>github.com/raiden6767/PrivCord</div></div></AbsoluteFill>; };

const S: Record<string, React.FC<P>> = {H1, H2, T1, T2, P1, P2, S1, A1, A2, N1: (p) => <N {...p} n={0} />, N2: (p) => <N {...p} n={1} />, N3: (p) => <N {...p} n={2} />, C1, X1, X2, G1, D1, B1, F1, B2, BK, DL, V1, R1, R2, K1, O1, E1};
const BG: Record<string, string> = {H2: c.yellow, A2: c.yellow, X2: c.yellow, G1: c.yellow, B2: c.yellow, R2: c.yellow, O1: c.yellow, E1: c.yellow, P1: c.bone, N1: c.bone, N2: c.bone, N3: c.bone, B1: c.bone, DL: c.bone};

/** every cut: a yellow bar whips across (7 frames), and the incoming scene punches in */
const Wipe: React.FC<{cuts: number[]}> = ({cuts}) => { const f = useCurrentFrame(); return <>{cuts.map((cut) => { const k = (f - (cut - 3)) / 7; if (k < 0 || k > 1) return null; return <div key={cut} style={{position: 'absolute', top: 0, left: interpolate(k, [0, 1], [-W, W], {easing: theme.ease.inOut}), width: W, height: H, background: c.yellow, borderLeft: `0px solid ${c.ink}`}} />; })}</>; };
const Punch: React.FC<{children: React.ReactNode}> = ({children}) => { const f = useCurrentFrame(); const k = interpolate(f, [0, 8], [1.045, 1], {...clamp, easing: theme.ease.out}); return <AbsoluteFill style={{transform: `scale(${k})`}}>{children}</AbsoluteFill>; };

export const Long: React.FC = () => (
  <AbsoluteFill style={{background: c.ink}}>
    <Fonts />
    {LINES.map((l) => { const El = S[l.id]; return <Sequence key={l.id} from={fr(l.start)} durationInFrames={fr(l.len) + 4}><AbsoluteFill style={{background: BG[l.id] ?? c.ink}}><Punch><El l={l} /></Punch></AbsoluteFill></Sequence>; })}
    <Wipe cuts={LINES.slice(1).map((l) => fr(l.start))} />
  </AbsoluteFill>
);
export const longTotal = TOTAL;
