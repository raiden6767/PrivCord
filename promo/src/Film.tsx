import React from 'react';
import {AbsoluteFill, Img, Sequence, interpolate, spring, staticFile, useCurrentFrame, useVideoConfig} from 'remotion';
import {theme, W, H, FPS} from './theme';
import {line, lines, total, fr, wordT, words, Line} from './time';

export const c = theme.c;
export const clamp = {extrapolateLeft: 'clamp', extrapolateRight: 'clamp'} as const;
export const ease = (f: number, a: number, b: number, e = theme.ease.out) => interpolate(f, [a, b], [0, 1], {...clamp, easing: e});

export const Fonts = () => (
  <style>{`
@font-face{font-family:'Bricolage Grotesque';src:url(${staticFile('fonts/bricolage-grotesque-latin.woff2')}) format('woff2');font-weight:200 800}
@font-face{font-family:'Inter';src:url(${staticFile('fonts/Inter-Regular.otf')});font-weight:400}
@font-face{font-family:'Inter';src:url(${staticFile('fonts/Inter-SemiBold.otf')});font-weight:600}
@font-face{font-family:'Inter';src:url(${staticFile('fonts/Inter-Bold.otf')});font-weight:700}`}</style>
);

/** Words land just before they are spoken. `emph` words turn yellow. */
export const Words: React.FC<{l: Line; t0: number; size: number; emph?: string[]; color?: string; hot?: string; align?: 'left' | 'center'; weight?: number}> = ({l, t0, size, emph = [], color = c.bone, hot = c.yellow, align = 'left', weight = 700}) => {
  const f = useCurrentFrame();
  return (
    <div style={{display: 'flex', flexWrap: 'wrap', columnGap: size * 0.24, rowGap: size * 0.04, justifyContent: align === 'center' ? 'center' : 'flex-start', fontFamily: theme.display, fontWeight: weight, fontSize: size, lineHeight: 1.04, letterSpacing: -size * 0.025}}>
      {words(l).map((wd, i) => {
        const p = spring({frame: f - (wd.t - 0.08 - t0) * FPS, fps: FPS, config: theme.spring.snappy});
        const isHot = emph.includes(wd.w.toLowerCase().replace(/[^a-z']/g, ''));
        return <span key={i} style={{display: 'inline-block', opacity: Math.min(1, p * 1.4), transform: `translateY(${(1 - p) * 40}px)`, color: isHot ? hot : color}}>{wd.w}</span>;
      })}
    </div>
  );
};

/** A real screenshot in a hairline frame, with a slow camera drift. */
export const Shot: React.FC<{src: string; w: number; x: number; y: number; z?: [number, number]; focus?: [number, number]; enter?: number; ar: number; rise?: number}> = ({src, w, x, y, z = [1, 1.06], focus = [0.5, 0.5], enter = 0, ar, rise = 60}) => {
  const f = useCurrentFrame(); const {durationInFrames: D} = useVideoConfig();
  const p = spring({frame: f - enter, fps: FPS, config: theme.spring.smooth});
  const sc = interpolate(f, [0, D], z, clamp);
  const h = w / ar;
  return (
    <div style={{position: 'absolute', left: x, top: y + (1 - p) * rise, width: w, height: h, opacity: Math.min(1, p * 1.5), borderRadius: 16, overflow: 'hidden', border: `1px solid ${c.line}`, background: c.card}}>
      <Img src={staticFile(src)} style={{width: '100%', height: '100%', objectFit: 'cover', transformOrigin: `${focus[0] * 100}% ${focus[1] * 100}%`, transform: `scale(${sc})`}} />
    </div>
  );
};

export const Chip: React.FC<{text: string; at: number; t0: number; x: number; y: number; dark?: boolean}> = ({text, at, t0, x, y, dark}) => {
  const f = useCurrentFrame(); const p = spring({frame: f - (at - t0) * FPS, fps: FPS, config: theme.spring.snappy});
  return <div style={{position: 'absolute', left: x, top: y, opacity: Math.min(1, p * 1.5), transform: `translateY(${(1 - p) * 24}px) scale(${0.96 + 0.04 * p})`, background: dark ? c.ink : c.yellow, color: dark ? c.yellow : c.ink, fontFamily: theme.text, fontWeight: 700, fontSize: 34, padding: '14px 26px', borderRadius: 999}}>{text}</div>;
};

const Pill: React.FC<{text: string}> = ({text}) => (
  <div style={{display: 'inline-block', fontFamily: theme.text, fontWeight: 600, fontSize: 28, color: c.dim, border: `1px solid ${c.line}`, borderRadius: 999, padding: '10px 22px'}}>{text}</div>
);

/* ---------------- scenes ---------------- */
type P = {t0: number};

const S0: React.FC<P> = ({t0}) => {
  const f = useCurrentFrame(); const l = line('L0'); const dot = ease(f, 0, 14);
  const bar = ease(f, (wordT('L0', 2) - t0) * FPS, (wordT('L0', 2) - t0) * FPS + 16);
  return (
    <AbsoluteFill style={{padding: '0 140px', justifyContent: 'center'}}>
      <div style={{width: 28 * dot, height: 28 * dot, borderRadius: 14, background: c.yellow, marginBottom: 46}} />
      <Words l={l} t0={t0} size={210} emph={["nobody", "else's"]} />
      <div style={{marginTop: 30, height: 14, width: 1130 * bar, background: c.yellow, borderRadius: 7}} />
    </AbsoluteFill>
  );
};

const S1: React.FC<P> = ({t0}) => {
  const f = useCurrentFrame();
  const steps = ['shots/desk-maya-1.png', 'shots/desk-maya-2.png', 'shots/desk-maya-3.png', 'shots/desk-maya-4.png', 'shots/desk-maya-5.png'];
  const k = Math.min(4, Math.floor(ease(f, 14, 70, (x) => x) * 5));
  return (
    <AbsoluteFill>
      <Shot src="shots/desk-maya-1.png" w={1100} x={740} y={170} ar={1100 / 740} z={[1.12, 1.2]} focus={[0.8, 0.3]} />
      {steps.map((s, i) => (i > 0 && k >= i ? <div key={s} style={{position: 'absolute', left: 740, top: 170, width: 1100, height: 740, borderRadius: 16, overflow: 'hidden'}}><Img src={staticFile(s)} style={{width: '100%', height: '100%', objectFit: 'cover', transformOrigin: '80% 30%', transform: `scale(${interpolate(f, [0, 150], [1.12, 1.2], clamp)})`}} /></div> : null))}
      <div style={{position: 'absolute', left: 90, top: 170, width: 600}}>
        <Img src={staticFile('icon.png')} style={{width: 120, height: 120, borderRadius: 28, marginBottom: 34, opacity: ease(f, 2, 14)}} />
        <Words l={line('L1')} t0={t0} size={96} emph={['privcord']} />
        <div style={{marginTop: 26}}><Words l={line('L2')} t0={t0} size={62} emph={['private', 'middle']} /></div>
      </div>
    </AbsoluteFill>
  );
};

const S2: React.FC<P> = ({t0}) => {
  const l = line('A0');
  return (
    <AbsoluteFill>
      <Shot src="shots/add-friend.png" w={1180} x={90} y={110} ar={1180 / 760} z={[1.6, 1.8]} focus={[0.27, 0.32]} />
      <div style={{position: 'absolute', left: 1330, top: 190, width: 520}}>
        <Words l={l} t0={t0} size={70} emph={['qr', 'six']} />
      </div>
      <Chip text="apple · river · stone · cloud · maple · quiet" at={wordT('A0', 7)} t0={t0} x={90} y={930} />
    </AbsoluteFill>
  );
};

const S3: React.FC<P> = ({t0}) => {
  const f = useCurrentFrame(); const l = line('A1');
  const run = ease(f, (wordT('A1', 3) - t0) * FPS, (wordT('A1', 3) - t0) * FPS + 40, theme.ease.inOut);
  return (
    <AbsoluteFill>
      <Shot src="shots/phone-chat.png" w={480} x={190} y={90} ar={420 / 860} z={[1, 1.05]} focus={[0.5, 0.3]} />
      <Shot src="shots/desk-maya-5.png" w={1000} x={800} y={470} ar={1000 / 560} z={[1.5, 1.62]} focus={[0.75, 0.3]} enter={10} />
      <div style={{position: 'absolute', left: 790, top: 90, width: 1020}}><Words l={l} t0={t0} size={64} emph={['sealed', 'opened']} /></div>
      {/* the sealed message travels from one device to the other */}
      <div style={{position: 'absolute', left: 700 + run * 330, top: 700 - run * 40, width: 64, height: 64, borderRadius: 32, background: c.yellow, opacity: run > 0 && run < 1 ? 1 : 0, display: 'flex', alignItems: 'center', justifyContent: 'center'}}>
        <svg width="30" height="30" viewBox="0 0 24 24" fill="none" stroke={c.ink} strokeWidth="2.4"><rect x="5" y="11" width="14" height="9" rx="2" /><path d="M8 11V8a4 4 0 0 1 8 0v3" /></svg>
      </div>
    </AbsoluteFill>
  );
};

const S4: React.FC<P> = ({t0}) => {
  const f = useCurrentFrame(); const l = line('A2');
  const rows: [string, number][] = [['Phone number', 1], ['Account', 4], ['A server that reads', 6]];
  return (
    <AbsoluteFill style={{background: c.bone, padding: '0 140px', justifyContent: 'center'}}>
      <div style={{fontFamily: theme.text, fontWeight: 700, fontSize: 34, color: c.ink, marginBottom: 36, letterSpacing: 2, textTransform: 'uppercase'}}>What PrivCord does not need</div>
      {rows.map(([label, wi], i) => {
        const at = (wordT('A2', wi) - t0) * FPS;
        const p = spring({frame: f - (at - 14), fps: FPS, config: theme.spring.snappy}); const strike = ease(f, at, at + 12);
        return (
          <div key={label} style={{position: 'relative', alignSelf: 'flex-start', marginBottom: 26, fontFamily: theme.display, fontWeight: 800, fontSize: 170, lineHeight: 1, letterSpacing: -5, color: c.ink, opacity: Math.min(1, p * 1.5), transform: `translateX(${(1 - p) * -80}px)`}}>
            {label}
            <div style={{position: 'absolute', left: -10, top: '54%', height: 14, width: `calc(${strike * 100}% + 20px)`, background: c.yellow, mixBlendMode: 'normal', borderRadius: 4}} />
          </div>
        );
      })}
    </AbsoluteFill>
  );
};

const S5: React.FC<P> = ({t0}) => {
  const f = useCurrentFrame(); const l = line('D0');
  const link = ease(f, 8, 36, theme.ease.inOut);
  return (
    <AbsoluteFill>
      <Shot src="shots/desk-maya-5.png" w={1100} x={90} y={400} ar={16 / 9} z={[1.0, 1.08]} focus={[0.2, 0.3]} />
      <Shot src="shots/phone-chat.png" w={400} x={1420} y={300} ar={420 / 860} z={[1, 1.04]} focus={[0.5, 0.2]} enter={8} />
      <div style={{position: 'absolute', left: 90, top: 120, width: 1500}}><Words l={l} t0={t0} size={68} emph={['laptop', 'phone', 'step']} /></div>
      <svg style={{position: 'absolute', left: 1200, top: 600, width: 220, height: 40}} viewBox="0 0 220 40"><line x1="0" y1="20" x2={220 * link} y2="20" stroke={c.yellow} strokeWidth="6" strokeLinecap="round" strokeDasharray="2 14" /></svg>
    </AbsoluteFill>
  );
};

const S6: React.FC<P> = ({t0}) => {
  const f = useCurrentFrame(); const p = ease(f, 6, 52, theme.ease.inOut); const l = line('F0');
  const pct = Math.round(p * 100); const gb = (1.8 * p).toFixed(1);
  const cell = (i: number) => (i / 40 < p ? c.yellow : 'rgba(243,240,232,0.12)');
  return (
    <AbsoluteFill style={{padding: '0 140px'}}>
      <div style={{position: 'absolute', left: 140, top: 150, width: 1500}}><Words l={l} t0={t0} size={74} emph={['two', 'gigabytes']} /></div>
      <div style={{position: 'absolute', left: 140, top: 480, width: 1640, background: c.card, border: `1px solid ${c.line}`, borderRadius: 16, padding: '46px 54px'}}>
        <div style={{display: 'flex', justifyContent: 'space-between', fontFamily: theme.text, fontWeight: 600, fontSize: 38, color: c.bone}}>
          <span>holiday-video.mov</span><span style={{color: c.yellow}}>{gb} GB of 1.8 GB</span>
        </div>
        <div style={{display: 'flex', gap: 8, marginTop: 36}}>
          {Array.from({length: 40}).map((_, i) => <div key={i} style={{flex: 1, height: 70, borderRadius: 8, background: cell(i)}} />)}
        </div>
        <div style={{marginTop: 28, fontFamily: theme.text, fontWeight: 600, fontSize: 30, color: c.dim}}>{pct}% · piece by piece, straight from device to device</div>
      </div>
    </AbsoluteFill>
  );
};

const S7: React.FC<P> = ({t0}) => {
  const f = useCurrentFrame(); const l = line('R0');
  const card = (x: number, title: string, sub: string, at: number) => {
    const p = spring({frame: f - at, fps: FPS, config: theme.spring.smooth});
    return (
      <div style={{position: 'absolute', left: x, top: 470, width: 780, height: 380, background: c.card, border: `1px solid ${c.line}`, borderRadius: 16, padding: 54, opacity: Math.min(1, p * 1.5), transform: `translateY(${(1 - p) * 60}px)`}}>
        <div style={{fontFamily: theme.display, fontWeight: 800, fontSize: 84, color: c.yellow, letterSpacing: -2}}>{title}</div>
        <div style={{fontFamily: theme.text, fontWeight: 400, fontSize: 38, color: c.bone, marginTop: 24, lineHeight: 1.35}}>{sub}</div>
      </div>
    );
  };
  return (
    <AbsoluteFill>
      <div style={{position: 'absolute', left: 140, top: 150, width: 1500}}><Words l={l} t0={t0} size={74} emph={['server', 'none']} /></div>
      {card(140, 'Your server', 'A small self-hosted relay on a Pi or an old laptop. You hold the keys.', 6)}
      {card(990, 'No server', 'Devices on the same network find each other directly.', 12)}
    </AbsoluteFill>
  );
};

const S8: React.FC<P> = ({t0}) => {
  const f = useCurrentFrame(); const {durationInFrames: D} = useVideoConfig();
  const p = spring({frame: f, fps: FPS, config: theme.spring.smooth});
  const out = ease(f, D - 12, D - 2, (x) => x);
  return (
    <AbsoluteFill style={{background: c.yellow, alignItems: 'center', justifyContent: 'center'}}>
      <div style={{textAlign: 'center', opacity: 1 - out, transform: `scale(${0.94 + 0.06 * p})`}}>
        <Img src={staticFile('icon.png')} style={{width: 180, height: 180, borderRadius: 40, marginBottom: 30}} />
        <div style={{fontFamily: theme.display, fontWeight: 800, fontSize: 250, lineHeight: 1, letterSpacing: -9, color: c.ink}}>PrivCord</div>
        <div style={{fontFamily: theme.display, fontWeight: 600, fontSize: 70, letterSpacing: -2, color: c.ink, marginTop: 16, opacity: ease(f, (wordT('E0', 2) - t0) * FPS, (wordT('E0', 2) - t0) * FPS + 14)}}>Private by design.</div>
      </div>
    </AbsoluteFill>
  );
};

const G: {id: string; el: React.FC<P>}[] = [
  {id: 'L0', el: S0}, {id: 'L1', el: S1}, {id: 'A0', el: S2}, {id: 'A1', el: S3}, {id: 'A2', el: S4}, {id: 'D0', el: S5}, {id: 'F0', el: S6}, {id: 'R0', el: S7}, {id: 'E0', el: S8},
];

/** A flat yellow bar whips across at every cut, on the beat. */
const Wipe: React.FC<{cuts: number[]}> = ({cuts}) => {
  const f = useCurrentFrame();
  return (
    <>
      {cuts.map((cut) => {
        const k = (f - (cut - 4)) / 8; if (k < 0 || k > 1) return null;
        const x = interpolate(k, [0, 1], [-W, W], {easing: theme.ease.inOut});
        return <div key={cut} style={{position: 'absolute', top: 0, left: x, width: W, height: H, background: c.yellow}} />;
      })}
    </>
  );
};

export const Film: React.FC = () => {
  const starts = G.map((s) => line(s.id).start);
  const bg = (i: number) => (G[i].id === 'A2' ? c.bone : G[i].id === 'E0' ? c.yellow : c.ink);
  return (
    <AbsoluteFill style={{background: c.ink}}>
      <Fonts />
      {G.map((s, i) => {
        const a = starts[i]; const b = i + 1 < G.length ? starts[i + 1] : total;
        const El = s.el;
        return <Sequence key={s.id} from={fr(a)} durationInFrames={fr(b) - fr(a) + 6}><AbsoluteFill style={{background: bg(i)}}><El t0={a} /></AbsoluteFill></Sequence>;
      })}
      <Wipe cuts={starts.slice(1).map(fr)} />
    </AbsoluteFill>
  );
};
