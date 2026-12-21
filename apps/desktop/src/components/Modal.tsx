import { createContext, useContext, useEffect, useRef, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { ArrowLeftIcon, XIcon } from './Icons';
import { diag, plainTitle } from '../lib/diag';

const DialogDepth = createContext(0);

function topDialog() {
  let top: HTMLElement | undefined;
  for (const dialog of document.querySelectorAll<HTMLElement>('.modal[data-dialog-depth]')) {
    if (!top || Number(dialog.dataset.dialogDepth) >= Number(top.dataset.dialogDepth)) top = dialog;
  }
  return top;
}

export function Modal({
  open,
  onClose,
  title,
  eyebrow,
  children,
  wide,
  footer,
  dismissible = true,
  className,
  page,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  eyebrow?: string;
  children: ReactNode;
  wide?: boolean;
  footer?: ReactNode;
  /** False for flows that must finish (first-run identity): no close button. */
  dismissible?: boolean;
  /** Extra classes on the dialog box (for example "tall": a fixed height, so a dialog with tabs does not change size). */
  className?: string;
  /** A full-window page (Settings) instead of a dialog over the app: no click-outside close, Esc and the Back button close it. */
  page?: boolean;
}) {
  const depth = useContext(DialogDepth);
  const dialogRef = useRef<HTMLDivElement>(null);
  const previousFocus = useRef<Element | null>(null);
  // Callers often pass a new onClose on every render; keeping it in a ref stops the effect below (which moves focus to
  // the first control) from running again on each keystroke.
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  const dismissibleRef = useRef(dismissible);
  dismissibleRef.current = dismissible;

  useEffect(() => {
    if (!open) return;
    diag('nav', 'dialog opened', plainTitle(title));
    previousFocus.current = document.activeElement;
    const dialog = dialogRef.current;
    const focusables = () =>
      Array.from(
        dialog?.querySelectorAll<HTMLElement>(
          'button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])',
        ) ?? [],
      ).filter((item) => item.tabIndex >= 0 && !item.closest('[hidden], [inert]') && !item.matches(':disabled, input[type="hidden"]'));
    if (topDialog() === dialog && !dialog?.closest('[inert]')) {
      (dialog?.querySelector<HTMLElement>('[data-autofocus]') ?? focusables()[0])?.focus();
    }
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      // Under the lock screen (made inert): Escape or Enter must not dismiss or answer a dialog nobody can see.
      if (event.defaultPrevented || topDialog() !== dialog || dialog?.closest('[inert]')) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        if (dismissibleRef.current) closeRef.current();
        return;
      }
      if (event.key !== 'Tab') return;
      const list = focusables();
      if (list.length === 0) return;
      const first = list[0];
      const last = list[list.length - 1];
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last?.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first?.focus();
      }
    };
    document.addEventListener('keydown', onKeyDown);
    return () => {
      diag('nav', 'dialog closed', plainTitle(title));
      document.removeEventListener('keydown', onKeyDown);
      if (previousFocus.current instanceof HTMLElement) previousFocus.current.focus();
    };
  }, [open]);

  if (!open) return null;

  return createPortal(
    <div
      style={depth > 0 ? { zIndex: 100 + depth } : undefined}
      className={`modal-backdrop ${page ? 'page' : ''}`}
      onMouseDown={(event) => {
        if (dismissible && !page && event.target === event.currentTarget) onClose();
      }}
    >
      <div
        className={`modal ${wide ? 'wide' : ''} ${page ? 'page' : ''} ${className ?? ''}`}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        data-dialog-depth={depth}
        ref={dialogRef}
      >
        <header className="modal-header">
          <div>
            {eyebrow ? <p className="eyebrow">{eyebrow}</p> : null}
            <h2>{title}</h2>
          </div>
          {dismissible ? (
            <button
              type="button"
              className="icon-button subtle"
              onClick={onClose}
              aria-label={page ? 'Back to chats' : 'Close dialog'}
            >
              {page ? <ArrowLeftIcon size={18} /> : <XIcon size={18} />}
            </button>
          ) : null}
        </header>
        <div className="modal-body"><DialogDepth.Provider value={depth + 1}>{children}</DialogDepth.Provider></div>
        {footer ? <footer className="modal-footer">{footer}</footer> : null}
      </div>
    </div>,
    document.body,
  );
}
