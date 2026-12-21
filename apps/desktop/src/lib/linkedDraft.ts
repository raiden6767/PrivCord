import { useEffect, useRef } from 'react';

type DraftResult = { saved: boolean; current: string };
type ChatTool = <T>(action: string, id: string, value?: string) => Promise<T>;

/** Save quiet periods and the final edit on leaving. Clean composers follow changes from other devices. */
export function useLinkedDraft(
  tool: ChatTool | undefined, id: string | undefined, revision: number | undefined,
  show: (text: string) => void, error: (message: string) => void,
): (text: string) => void {
  const value = useRef('');
  const known = useRef<string | undefined>(undefined);
  const dirty = useRef(false);
  const conflicted = useRef(false);
  const saving = useRef<Promise<void>>(Promise.resolve());
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  function write() {
    if (!tool || !id || !dirty.current || conflicted.current) return;
    const text = value.current;
    saving.current = saving.current.then(async () => {
      if (conflicted.current || !dirty.current) return;
      // No displayed draft yet: only save over an empty server draft. A non-empty draft needs an explicit follow-up edit.
      const expected = known.current ?? '';
      const result = await tool<DraftResult>('set_draft', id, JSON.stringify({ expected, text }));
      known.current = result.current;
      if (!result.saved) {
        conflicted.current = true;
        error('A linked device changed this draft. Keep typing to save this version.');
        return;
      }
      if (text === value.current) dirty.current = false;
    }).catch(() => error('Could not save the draft.'));
  }

  useEffect(() => {
    if (!tool || !id) return;
    let active = true;
    const check = async () => {
      await saving.current;
      if (!active || dirty.current) return;
      const before = known.current;
      const text = await tool<string>('draft', id).catch(() => undefined);
      if (!active || dirty.current || before !== known.current || typeof text !== 'string') return;
      known.current = text;
      value.current = text;
      show(text);
    };
    void check();
    return () => {
      active = false;
    };
    // The composer is keyed by its conversation, and HostedChatEngine binds the tool once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tool, id, revision]);

  useEffect(() => {
    // Closing the window drops the page without unmounting, so flush the last quiet period on pagehide too.
    const flush = () => {
      clearTimeout(timer.current);
      if (dirty.current) write();
    };
    window.addEventListener('pagehide', flush);
    return () => {
      window.removeEventListener('pagehide', flush);
      flush();
    };
    // The composer is keyed by its conversation.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tool, id]);

  return (text: string) => {
    value.current = text;
    show(text);
    if (!tool || !id) return;
    conflicted.current = false;
    dirty.current = true;
    clearTimeout(timer.current);
    timer.current = setTimeout(write, 400);
  };
}
