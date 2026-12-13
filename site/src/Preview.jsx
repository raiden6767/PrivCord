import { useState } from 'react';
import { CHAT_PREVIEWS, SHOTS, openShot } from './Gallery.jsx';
import { Icon, P } from './data.jsx';

const views = [
  ['Chats', ...CHAT_PREVIEWS],
  ['Groups', SHOTS[0], SHOTS[4]],
  ['Invites', SHOTS[1], SHOTS[3]],
];
export const previews = views.flatMap(([, wide, phone]) => [wide, phone]);

export function Preview({ asset }) {
  const [selection, select] = useState(0);
  const [, wide, phone] = views[selection];
  return (
    <div className="product-preview">
      <div className="hero-screens">
        <span className="orbit-lock" aria-hidden="true"><Icon d={P.lock} /></span>
        {[wide, phone].map(shot => (
          <button key={shot.src} type="button" className={`hero-shot hero-shot-${shot.phone ? 'phone' : 'desktop'}`}
            aria-label={`Enlarge ${shot.title}`} onClick={event => openShot(shot.src, event.currentTarget)}>
            <img src={asset(shot.src)} width={shot.w} height={shot.h} alt="" fetchPriority={shot.phone ? 'auto' : 'high'} />
          </button>
        ))}
      </div>
      <div className="preview-switch" role="group" aria-label="App previews">
        {views.map(([title], i) => <button type="button" key={title} aria-pressed={selection === i}
          onClick={() => select(i)}>{title}</button>)}
      </div>
    </div>
  );
}

const journey = [
  ['Your device', 'ph', 'Meet at the pier at six?', 'Your device encrypts the message before it leaves. Only the devices in the conversation have the keys to read it.'],
  ['Relay', 'lock', '•••  •••••  •••  ••••', 'A relay can carry the encrypted message when a direct connection fails. It can see connection details like IP addresses and timing, but it can’t read the text.'],
  ['Their device', 'laptop', 'Meet at the pier at six?', 'Their device decrypts the message. Once it arrives, the recipient can keep a copy, even if you erase your own chat.'],
];

export function MessageJourney({ Go }) {
  const [step, choose] = useState(1);
  const [label, , message, note] = journey[step];
  return (
    <section className="statement">
      <div className="wrap journey">
        <div>
          <h2 className="big">Who can read your messages?</h2>
          <p className="journey-note" aria-live="polite">{note}</p>
          <Go className="more" to="how">How messages travel →</Go>
        </div>
        <div className="journey-art">
          <div className="sample-line" style={{'--step': step}}>
            <div className="sample" key={step}>
              <span>{label}</span>
              <strong>{message}</strong>
            </div>
          </div>
          <div className="route-stops" role="group" aria-label="Follow an example message">
            {journey.map(([name, icon], i) =>
              <button key={name} type="button" aria-pressed={step === i} onClick={() => choose(i)}>
                <Icon d={P[icon]} />{name}
              </button>)}
          </div>
        </div>
      </div>
    </section>
  );
}
