import { useRef } from 'react';

export function Film({ asset }) {
  const dialog = useRef(null);
  const player = useRef(null);

  // Choose once per viewing so rotating the device never restarts playback.
  function watch() {
    const mode = matchMedia('(orientation: portrait)').matches ? 'Portrait' : 'Landscape';
    const video = player.current;
    video.src = asset(`one-weekend-${mode}.mp4`);
    dialog.current.showModal();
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
      <button className="btn ghost watch" type="button" onClick={watch} aria-haspopup="dialog">
        <svg width="18" height="18" viewBox="0 0 18 18" aria-hidden="true"><path fill="currentColor" d="M3 2v14l13-7Z" /></svg>
        Watch demo <span>1:32</span>
      </button>
      <dialog className="film" ref={dialog} aria-label="PrivCord demo" onClose={stop}
        onClick={event => { if (event.target === event.currentTarget) dialog.current.close(); }}>
        <div className="film-head">
          <strong>One weekend</strong>
          <button type="button" aria-label="Close video" onClick={() => dialog.current.close()}>×</button>
        </div>
        <video controls playsInline preload="none" ref={player} aria-label="Planning a trip with PrivCord">
          <track kind="captions" srcLang="en" label="English" src={asset('one-weekend.vtt')} />
        </video>
      </dialog>
    </>
  );
}
