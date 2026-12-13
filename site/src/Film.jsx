import { useRef, useState } from 'react';

export function Film({ asset }) {
  const [film, setFilm] = useState('privacy');
  const dialog = useRef(null);
  const player = useRef(null);

  // Choose once per viewing so rotating the device never restarts playback.
  function watch(name) {
    setFilm(name);
    const mode = matchMedia('(orientation: portrait)').matches ? 'Portrait' : 'Landscape';
    const video = player.current;
    video.src = asset(`${name}-${mode}.mp4`);
    if (!dialog.current.open) dialog.current.showModal();
    video.play().catch(() => {}); // Native controls remain available if autoplay is blocked.
  }

  function stop() {
    const video = player.current;
    video.pause();
    video.removeAttribute('src');
    video.load();
  }

  return (
    <>
      <button className="btn ghost watch" type="button" onClick={() => watch('privacy')} aria-haspopup="dialog">
        <svg width="18" height="18" viewBox="0 0 18 18" aria-hidden="true"><path fill="currentColor" d="M3 2v14l13-7Z" /></svg>
        Watch film <span>1:32</span>
      </button>
      <dialog className="film" ref={dialog} aria-label="PrivCord demo" onClose={stop}
        onClick={event => { if (event.target === event.currentTarget) dialog.current.close(); }}>
        <div className="film-head">
          <div className="film-options" role="group" aria-label="Choose video">
            {Object.entries({ privacy: 'Privacy', 'one-weekend': 'Chat demo' }).map(([key, title]) =>
              <button type="button" key={key} aria-pressed={film === key} onClick={() => film !== key && watch(key)}>{title}</button>)}
          </div>
          <button type="button" aria-label="Close video" onClick={() => dialog.current.close()}>×</button>
        </div>
        <video controls playsInline preload="none" ref={player} aria-label={film === 'privacy' ? 'Private by design' : 'Planning a trip with PrivCord'}>
          <track kind="captions" srcLang="en" label="English" src={asset(`${film}.vtt`)} />
        </video>
      </dialog>
    </>
  );
}
