/* Native Top-Layer `<dialog>` modals (`ModalSurface` + queued `DialogHost` for
   `prompt`/`confirm`). Uses `showModal()`, `closedby="any"` with pointer-box
   light-dismiss fallback, scroll containment, and `useTrackOverlay` so live
   mirror bounds react immediately without 60 Hz DOM polling. */

import { createContext, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { JSX, MouseEvent as ReactMouseEvent, PointerEvent as ReactPointerEvent, ReactNode } from 'react';
import { useT } from '../lib/i18n';
import { useTrackOverlay } from './modal';

export type PromptOptions = { placeholder?: string; confirmLabel?: string };

export type ConfirmOptions = {
  /** Short heading for the panel; the question itself stays in the body. */
  title?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  /** Renders the confirm button as `emu-btn danger` instead of `primary`. */
  danger?: boolean;
};

type PromptRequest = {
  id: number;
  kind: 'prompt';
  message: string;
  initial: string;
  opts: PromptOptions;
  resolve: (value: string | null) => void;
};

type ConfirmRequest = {
  id: number;
  kind: 'confirm';
  message: string;
  opts: ConfirmOptions;
  resolve: (value: boolean) => void;
};

type DialogRequest = PromptRequest | ConfirmRequest;

export type DialogApi = {
  prompt(message: string, initial?: string, opts?: PromptOptions): Promise<string | null>;
  confirm(message: string, opts?: ConfirmOptions): Promise<boolean>;
};

const DialogContext = createContext<DialogApi | null>(null);

const SUPPORTS_CLOSED_BY =
  typeof HTMLDialogElement !== 'undefined' && 'closedBy' in HTMLDialogElement.prototype;

function isPointOutsideDialog(clientX: number, clientY: number, dlg: HTMLDialogElement): boolean {
  if (clientX === 0 && clientY === 0) return false;
  const rect = dlg.getBoundingClientRect();
  if (rect.width === 0 && rect.height === 0) return false;
  return clientX < rect.left || clientX > rect.right || clientY < rect.top || clientY > rect.bottom;
}

export function useDialogs(): DialogApi {
  const api = useContext(DialogContext);
  if (!api) throw new Error('useDialogs() needs a <DialogHost> above in the tree.');
  return api;
}

/**
 * Reusable Top-Layer `<dialog>` surface for in-app modals (MCP, Settings,
 * Command Palette, AVD Wizard, Wi-Fi Pairing).
 */
export function ModalSurface(props: {
  open: boolean;
  onClose: () => void;
  ariaLabelledBy?: string;
  ariaLabel?: string;
  preventBackdropClose?: boolean;
  className?: string;
  children: ReactNode;
}): JSX.Element | null {
  const { open, onClose, ariaLabelledBy, ariaLabel, preventBackdropClose = false, className, children } = props;
  const dlgRef = useRef<HTMLDialogElement | null>(null);
  const pointerDownOutside = useRef(false);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useTrackOverlay(open);

  useLayoutEffect(() => {
    if (!open) return undefined;
    const dlg = dlgRef.current;
    if (!dlg) return undefined;
    const previous = document.activeElement as HTMLElement | null;
    if (!dlg.open) {
      try {
        dlg.showModal();
      } catch {
        dlg.setAttribute('open', '');
      }
    }
    return () => {
      if (dlg.open) {
        dlg.returnValue = '';
        try {
          dlg.close();
        } catch {
          dlg.removeAttribute('open');
        }
      }
      if (previous && previous.isConnected) {
        previous.focus();
      }
    };
  }, [open]);

  if (!open) return null;

  const closedByValue = preventBackdropClose ? 'closerequest' : 'any';
  const extraAttrs = { closedby: closedByValue } as Record<string, string>;

  const handlePointerDown = (event: ReactPointerEvent<HTMLDialogElement>) => {
    if (preventBackdropClose || SUPPORTS_CLOSED_BY) return;
    const dlg = dlgRef.current;
    pointerDownOutside.current = Boolean(
      dlg && event.target === dlg && isPointOutsideDialog(event.clientX, event.clientY, dlg)
    );
  };

  const handleClick = (event: ReactMouseEvent<HTMLDialogElement>) => {
    if (preventBackdropClose || SUPPORTS_CLOSED_BY) return;
    const dlg = dlgRef.current;
    if (
      pointerDownOutside.current &&
      dlg &&
      event.target === dlg &&
      isPointOutsideDialog(event.clientX, event.clientY, dlg)
    ) {
      pointerDownOutside.current = false;
      onCloseRef.current();
    }
  };

  return (
    <dialog
      ref={dlgRef}
      className={className ? `dlg-native ${className}` : 'dlg-native'}
      aria-labelledby={ariaLabelledBy}
      aria-label={ariaLabelledBy ? undefined : ariaLabel}
      {...extraAttrs}
      onCancel={(event) => {
        event.preventDefault();
        onCloseRef.current();
      }}
      onClose={() => {
        if (dlgRef.current) dlgRef.current.returnValue = '';
      }}
      onPointerDown={handlePointerDown}
      onClick={handleClick}
    >
      {children}
    </dialog>
  );
}

export function DialogHost({ children }: { children: ReactNode }): JSX.Element {
  const [queue, setQueue] = useState<DialogRequest[]>([]);
  const nextId = useRef(0);

  const api = useMemo<DialogApi>(
    () => ({
      prompt: (message, initial = '', opts = {}) =>
        new Promise<string | null>((resolve) => {
          const id = nextId.current++;
          setQueue((current) => [...current, { id, kind: 'prompt', message, initial, opts, resolve }]);
        }),
      confirm: (message, opts = {}) =>
        new Promise<boolean>((resolve) => {
          const id = nextId.current++;
          setQueue((current) => [...current, { id, kind: 'confirm', message, opts, resolve }]);
        })
    }),
    []
  );

  const active = queue[0] ?? null;

  return (
    <DialogContext.Provider value={api}>
      {children}
      {active ? (
        <Dialog
          key={active.id}
          request={active}
          onAnswer={(value) => {
            if (active.kind === 'prompt') active.resolve(value as string | null);
            else active.resolve(value === true);
            setQueue((current) => (current[0] === active ? current.slice(1) : current));
          }}
        />
      ) : null}
    </DialogContext.Provider>
  );
}

function Dialog(props: { request: DialogRequest; onAnswer: (value: string | boolean | null) => void }) {
  const { request } = props;
  const t = useT();
  const isPrompt = request.kind === 'prompt';
  const [value, setValue] = useState(isPrompt ? request.initial : '');
  const dlgRef = useRef<HTMLDialogElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const confirmRef = useRef<HTMLButtonElement | null>(null);
  const pointerDownOutside = useRef(false);
  const answeredRef = useRef(false);
  const titleId = useId();

  useTrackOverlay(true);

  const answerOnce = (result: string | boolean | null) => {
    if (answeredRef.current) return;
    answeredRef.current = true;
    props.onAnswer(result);
  };

  const cancel = () => answerOnce(isPrompt ? null : false);
  const submit = () => answerOnce(isPrompt ? value.trim() : true);
  const cancelRef = useRef(cancel);
  cancelRef.current = cancel;

  useLayoutEffect(() => {
    const dlg = dlgRef.current;
    const previous = document.activeElement as HTMLElement | null;
    if (dlg && !dlg.open) {
      try {
        dlg.showModal();
      } catch {
        dlg.setAttribute('open', '');
      }
    }
    if (inputRef.current) {
      inputRef.current.focus();
      inputRef.current.select();
    } else {
      confirmRef.current?.focus();
    }
    return () => {
      if (dlg && dlg.open) {
        dlg.returnValue = '';
        try {
          dlg.close();
        } catch {
          dlg.removeAttribute('open');
        }
      }
      if (previous && previous.isConnected) {
        previous.focus();
      }
    };
  }, []);

  /* Fallback Escape handler when showModal() isn't active in synthetic test DOMs */
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      if (dlgRef.current && dlgRef.current !== document.activeElement && !dlgRef.current.contains(document.activeElement)) {
        return;
      }
      event.preventDefault();
      cancelRef.current();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, []);

  const title = isPrompt ? request.message : (request.opts.title ?? t('Confirm'));
  const confirmLabel = request.opts.confirmLabel ?? (isPrompt ? 'OK' : t('Confirm'));
  const cancelLabel = (!isPrompt && request.opts.cancelLabel) || t('Cancel');
  const danger = !isPrompt && Boolean(request.opts.danger);
  const extraAttrs = { closedby: 'any' } as Record<string, string>;

  return (
    <dialog
      ref={dlgRef}
      className="dlg-native dlg"
      aria-labelledby={titleId}
      {...extraAttrs}
      onCancel={(event) => {
        event.preventDefault();
        cancelRef.current();
      }}
      onClose={() => {
        if (dlgRef.current) dlgRef.current.returnValue = '';
        cancelRef.current();
      }}
      onPointerDown={(event) => {
        if (SUPPORTS_CLOSED_BY) return;
        const dlg = dlgRef.current;
        pointerDownOutside.current = Boolean(
          dlg && event.target === dlg && isPointOutsideDialog(event.clientX, event.clientY, dlg)
        );
      }}
      onClick={(event) => {
        if (SUPPORTS_CLOSED_BY) return;
        const dlg = dlgRef.current;
        if (
          pointerDownOutside.current &&
          dlg &&
          event.target === dlg &&
          isPointOutsideDialog(event.clientX, event.clientY, dlg)
        ) {
          pointerDownOutside.current = false;
          cancelRef.current();
        }
      }}
    >
      <div className="dlg-head">
        <h2 className="dlg-title" id={titleId}>
          {title}
        </h2>
      </div>
      <div className="dlg-body">
        {isPrompt ? null : <p className="dlg-msg">{request.message}</p>}
        {isPrompt ? (
          <input
            ref={inputRef}
            type="text"
            className="dlg-input"
            value={value}
            placeholder={request.opts.placeholder}
            aria-label={request.message}
            onChange={(event) => setValue(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                event.preventDefault();
                submit();
              }
            }}
          />
        ) : null}
      </div>
      <div className="dlg-actions">
        <button type="button" className="emu-btn" onClick={cancel}>
          {cancelLabel}
        </button>
        <button
          type="button"
          ref={confirmRef}
          className={danger ? 'emu-btn danger' : 'emu-btn primary'}
          onClick={submit}
        >
          {confirmLabel}
        </button>
      </div>
    </dialog>
  );
}
