/* Shared Flagship Presentational Kit for DroidDock.
   Purely presentational + local interaction physics (no Tauri IPC calls). */
import type {
  ComponentProps,
  CSSProperties,
  JSX,
  KeyboardEvent as ReactKeyboardEvent,
  PointerEvent as ReactPointerEvent,
  ReactNode,
  RefObject
} from 'react';
import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { AlertTriangle, Check, ChevronDown, Copy, Loader2, Search, Trash2, X } from 'lucide-react';
import { useT } from '../lib/i18n';
import { useTrackOverlay } from './modal';

/* ------------------------------------------------------------------- theme */

export type ThemeMode = 'dark' | 'light' | 'system';

const THEME_STORAGE_KEY = 'droiddock-theme';

export function getThemeMode(): ThemeMode {
  try {
    const stored = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (stored === 'dark' || stored === 'light' || stored === 'system') {
      return stored;
    }
  } catch {
    /* ignore restricted storage */
  }
  return 'dark';
}

export function setThemeMode(mode: ThemeMode): void {
  try {
    window.localStorage.setItem(THEME_STORAGE_KEY, mode);
  } catch {
    /* ignore restricted storage */
  }
  if (typeof document === 'undefined') return;
  const root = document.documentElement;
  root.classList.add('theme-switching');
  let meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
  if (!meta) {
    meta = document.createElement('meta');
    meta.name = 'color-scheme';
    document.head.appendChild(meta);
  }
  const scheme = mode === 'light' ? 'light' : mode === 'system' ? 'light dark' : 'dark';
  meta.setAttribute('content', scheme);
  void root.offsetWidth;
  window.requestAnimationFrame(() => {
    root.classList.remove('theme-switching');
  });
}

/* ---------------------------------------------------------- core primitives */

export function Panel(props: {
  title?: string;
  icon?: ReactNode;
  subtitle?: string;
  actions?: ReactNode;
  children?: ReactNode;
  className?: string;
}) {
  return (
    <section className={props.className ? `panel ${props.className}` : 'panel'}>
      {props.title || props.actions ? (
        <header className="panel-heading">
          {props.icon}
          {props.title ? <h2>{props.title}</h2> : null}
          {props.actions ? <div className="panel-actions">{props.actions}</div> : null}
        </header>
      ) : null}
      {props.subtitle ? <p className="panel-subtitle">{props.subtitle}</p> : null}
      {props.children}
    </section>
  );
}

export function Switch(props: {
  on: boolean;
  label?: string;
  hint?: string;
  disabled?: boolean;
  onToggle?: (next: boolean) => void;
}) {
  const [interacted, setInteracted] = useState(false);
  const switchClass = `switch${props.on ? ' on' : ''}${interacted ? ' is-init' : ''}`;
  return (
    <button
      type="button"
      className="toggle-row"
      disabled={props.disabled}
      aria-pressed={props.on}
      onClick={() => {
        setInteracted(true);
        props.onToggle?.(!props.on);
      }}
    >
      {props.label ? (
        <span>
          <b>{props.label}</b>
          {props.hint ? <small>{props.hint}</small> : null}
        </span>
      ) : null}
      <span className={switchClass} aria-hidden="true">
        <i />
      </span>
    </button>
  );
}

export function Pill(props: {
  tone?: 'accent' | 'cyan' | 'live' | 'muted' | 'warn' | 'danger';
  children: ReactNode;
  className?: string;
}) {
  const tone = props.tone ? ` ${props.tone}` : '';
  const extra = props.className ? ` ${props.className}` : '';
  return <span className={`pill${tone}${extra}`}>{props.children}</span>;
}

export function Stat(props: { value: ReactNode; label: string; hint?: ReactNode }) {
  return (
    <div className="stat">
      <b>{props.value}</b>
      <small>{props.label}</small>
      {props.hint ? <span className="stat-hint">{props.hint}</span> : null}
    </div>
  );
}

export function Bar(props: { percent: number; tone?: 'ok' | 'warn' | 'cyan' | 'duotone' }) {
  const pct = Math.max(0, Math.min(100, props.percent));
  return (
    <div className={props.tone ? `bar ${props.tone}` : 'bar'}>
      <i style={{ width: `${pct}%` }} />
    </div>
  );
}

export function IconChip(props: { children: ReactNode; soft?: boolean }) {
  return <span className={props.soft ? 'icon-chip soft' : 'icon-chip'}>{props.children}</span>;
}

export function Field(props: { label?: string; children: ReactNode; className?: string }) {
  return (
    <label className={props.className ? `field ${props.className}` : 'field'}>
      {props.label ? <span>{props.label}</span> : null}
      {props.children}
    </label>
  );
}

/* Range slider that exposes its position to CSS as `--fill`. */
export function Range(
  props: Omit<ComponentProps<'input'>, 'value' | 'min' | 'max' | 'onChange' | 'type'> & {
    value: number;
    min?: number;
    max?: number;
    onChange: (value: number) => void;
  }
) {
  const { value, min = 0, max = 100, onChange, style, ...rest } = props;
  const pct = max > min ? ((value - min) / (max - min)) * 100 : 0;
  return (
    <input
      {...rest}
      type="range"
      min={min}
      max={max}
      value={value}
      style={{ ...style, '--fill': `${pct}%` } as CSSProperties}
      onChange={(event) => onChange(Number(event.target.value))}
    />
  );
}

export function Empty(props: { text: string; framed?: boolean }) {
  return <p className={props.framed ? 'empty dd-inset-frame' : 'empty'}>{props.text}</p>;
}

/** Search input with the magnifier inside the field border and a clear action. */
export function SearchField(props: {
  value: string;
  onValue: (next: string) => void;
  placeholder: string;
  ariaLabel?: string;
  clearLabel?: string;
  className?: string;
  disabled?: boolean;
  inputRef?: RefObject<HTMLInputElement | null>;
}) {
  const t = useT();
  return (
    <span className={props.className ? `dd-search ${props.className}` : 'dd-search'}>
      <Search size={13} aria-hidden="true" />
      <input
        ref={props.inputRef}
        type="text"
        value={props.value}
        placeholder={props.placeholder}
        aria-label={props.ariaLabel ?? props.placeholder}
        disabled={props.disabled}
        onChange={(event) => props.onValue(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Escape' && props.value) {
            event.stopPropagation();
            props.onValue('');
          }
        }}
      />
      {props.value ? (
        <button
          type="button"
          className="dd-search-clear"
          aria-label={props.clearLabel ?? t('Clear search')}
          onClick={() => props.onValue('')}
        >
          <X size={12} />
        </button>
      ) : null}
    </span>
  );
}

/**
 * Toolbar container with optional `role="toolbar"` semantics and roving
 * Left/Right arrow-key navigation across toolbar buttons (without stealing
 * arrow keys from text inputs or open comboboxes).
 */
export function Toolbar(props: { children: ReactNode; ariaLabel?: string; className?: string }) {
  const rootRef = useRef<HTMLDivElement>(null);

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'ArrowRight' && event.key !== 'ArrowLeft' && event.key !== 'Home' && event.key !== 'End') {
      return;
    }
    const active = document.activeElement as HTMLElement | null;
    if (!active || !rootRef.current?.contains(active)) return;
    /* Never intercept arrow keys inside text inputs, textareas, range sliders, or open comboboxes */
    if (
      active instanceof HTMLTextAreaElement ||
      (active instanceof HTMLInputElement && active.type !== 'button' && active.type !== 'checkbox') ||
      active.getAttribute('role') === 'spinbutton' ||
      (active.getAttribute('role') === 'combobox' && active.getAttribute('aria-expanded') === 'true')
    ) {
      return;
    }
    const buttons = Array.from(
      rootRef.current.querySelectorAll<HTMLButtonElement>('button:not(:disabled)')
    );
    const idx = buttons.indexOf(active as HTMLButtonElement);
    if (idx < 0 || buttons.length <= 1) return;

    event.preventDefault();
    let nextIdx = idx;
    if (event.key === 'ArrowRight') nextIdx = (idx + 1) % buttons.length;
    else if (event.key === 'ArrowLeft') nextIdx = (idx - 1 + buttons.length) % buttons.length;
    else if (event.key === 'Home') nextIdx = 0;
    else if (event.key === 'End') nextIdx = buttons.length - 1;
    buttons[nextIdx]?.focus();
  };

  return (
    <div
      ref={rootRef}
      className={props.className ? `toolbar ${props.className}` : 'toolbar'}
      role={props.ariaLabel ? 'toolbar' : undefined}
      aria-label={props.ariaLabel}
      onKeyDown={onKeyDown}
    >
      {props.children}
    </div>
  );
}

/** Read-only key/value list used by every detail panel. */
export function Kv(props: { rows: [string, ReactNode][] }) {
  return (
    <dl className="kv">
      {props.rows.map(([key, value], index) => (
        <div key={`${key}-${index}`} style={{ display: 'contents' }}>
          <dt>{key}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Small helper so views never print "undefined"/"NaN" at the user. */
export function text(value: unknown, fallback = '-'): string {
  if (value === null || value === undefined) return fallback;
  const out = String(value);
  return out.length === 0 ? fallback : out;
}

export function bytes(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let index = 0;
  let size = value;
  while (size >= 1024 && index < units.length - 1) {
    size /= 1024;
    index += 1;
  }
  return `${size >= 100 || index === 0 ? Math.round(size) : size.toFixed(1)} ${units[index]}`;
}

/* ------------------------------------------------------ flagship controls */

export function Button(
  props: ComponentProps<'button'> & {
    variant?: 'default' | 'primary' | 'duotone' | 'ghost' | 'danger';
    size?: 'sm' | 'md';
  }
): JSX.Element {
  const { variant = 'default', size = 'md', className, type = 'button', ...rest } = props;
  const classes = [
    'emu-btn',
    variant !== 'default' ? variant : '',
    size === 'sm' ? 'sm' : '',
    className ?? ''
  ]
    .filter(Boolean)
    .join(' ');
  return <button type={type} className={classes} {...rest} />;
}

export function StatefulButton(
  props: Omit<ComponentProps<'button'>, 'onClick'> & {
    variant?: 'default' | 'primary' | 'duotone' | 'ghost' | 'danger';
    size?: 'sm' | 'md';
    onAction: () => Promise<unknown> | unknown;
  }
): JSX.Element {
  const { variant = 'default', size = 'md', onAction, className, disabled, children, type = 'button', ...rest } = props;
  const [phase, setPhase] = useState<'idle' | 'busy' | 'done' | 'error'>('idle');
  const timerRef = useRef<number>(0);

  useEffect(() => {
    return () => {
      if (timerRef.current) window.clearTimeout(timerRef.current);
    };
  }, []);

  const handleClick = async () => {
    if (disabled || phase === 'busy') return;
    if (timerRef.current) window.clearTimeout(timerRef.current);
    setPhase('busy');
    try {
      await onAction();
      setPhase('done');
    } catch {
      setPhase('error');
    }
    timerRef.current = window.setTimeout(() => {
      setPhase('idle');
      timerRef.current = 0;
    }, 1150);
  };

  const classes = [
    'emu-btn',
    'dd-stateful-btn',
    variant !== 'default' ? variant : '',
    size === 'sm' ? 'sm' : '',
    phase === 'error' ? 'is-error' : '',
    className ?? ''
  ]
    .filter(Boolean)
    .join(' ');

  return (
    <button
      type={type}
      className={classes}
      disabled={disabled}
      aria-busy={phase === 'busy' || undefined}
      data-phase={phase}
      onClick={() => {
        void handleClick();
      }}
      {...rest}
    >
      {phase === 'busy' ? (
        <Loader2 size={13} className="spin dd-stateful-glyph" aria-hidden="true" />
      ) : phase === 'done' ? (
        <Check size={13} className="dd-stateful-glyph done" aria-hidden="true" />
      ) : null}
      {children}
    </button>
  );
}

export function IconButton(
  props: ComponentProps<'button'> & {
    active?: boolean;
    tone?: 'default' | 'accent' | 'danger';
    size?: 'sm' | 'md';
    tip?: string;
  }
): JSX.Element {
  const { active, tone = 'default', size = 'md', tip, className, type = 'button', ...rest } = props;
  const classes = [
    'icon-btn',
    active ? 'active' : '',
    tone !== 'default' ? tone : '',
    size === 'sm' ? 'sm' : '',
    className ?? ''
  ]
    .filter(Boolean)
    .join(' ');

  const ariaPressed = active !== undefined ? active : rest['aria-pressed'];
  const ariaLabel = rest['aria-label'] ?? tip;

  return (
    <button
      type={type}
      className={classes}
      aria-pressed={ariaPressed}
      aria-label={ariaLabel}
      data-tip={tip ?? (rest as Record<string, unknown>)['data-tip'] as string | undefined}
      {...rest}
    />
  );
}

export function SegmentedControl<T extends string>(props: {
  value: T;
  options: { value: T; label?: ReactNode; icon?: ReactNode; disabled?: boolean; tip?: string; ariaLabel?: string }[];
  onChange: (next: T) => void;
  ariaLabel?: string;
  size?: 'sm' | 'md';
  className?: string;
}): JSX.Element {
  const rootRef = useRef<HTMLDivElement>(null);
  const pillRef = useRef<HTMLSpanElement>(null);
  const readyRef = useRef(false);

  useLayoutEffect(() => {
    const root = rootRef.current;
    const pill = pillRef.current;
    if (!root || !pill) return undefined;

    const sync = (animate: boolean) => {
      const active = root.querySelector<HTMLElement>('[aria-selected="true"]');
      if (!active) {
        pill.style.opacity = '0';
        return;
      }
      pill.style.opacity = '1';
      if (!animate) pill.style.transition = 'none';
      pill.style.width = `${active.offsetWidth}px`;
      pill.style.height = `${active.offsetHeight}px`;
      pill.style.transform = `translate3d(${active.offsetLeft}px, ${active.offsetTop}px, 0)`;
      if (!animate) {
        void pill.offsetWidth;
        pill.style.transition = '';
      }
    };

    sync(readyRef.current);
    readyRef.current = true;

    const ro = new ResizeObserver(() => sync(false));
    ro.observe(root);
    return () => ro.disconnect();
  }, [props.value, props.options.length]);

  const moveFocus = (currentIdx: number, step: number) => {
    const len = props.options.length;
    if (len === 0) return;
    for (let i = 1; i <= len; i += 1) {
      const idx = (currentIdx + step * i + len * 2) % len;
      const opt = props.options[idx];
      if (opt && !opt.disabled) {
        props.onChange(opt.value);
        const btns = rootRef.current?.querySelectorAll<HTMLButtonElement>('button[role="tab"]');
        btns?.[idx]?.focus();
        return;
      }
    }
  };

  const classes = ['dd-seg', props.size === 'sm' ? 'sm' : '', props.className ?? '']
    .filter(Boolean)
    .join(' ');

  return (
    <div ref={rootRef} role="tablist" aria-label={props.ariaLabel} className={classes}>
      <span ref={pillRef} className="dd-seg-pill" aria-hidden="true" />
      {props.options.map((opt, idx) => {
        const on = opt.value === props.value;
        return (
          <button
            key={opt.value}
            type="button"
            role="tab"
            aria-selected={on}
            aria-label={opt.ariaLabel}
            data-tip={opt.tip}
            disabled={opt.disabled}
            tabIndex={on ? 0 : -1}
            className={on ? 'dd-seg-btn on' : 'dd-seg-btn'}
            onClick={() => {
              if (!opt.disabled && opt.value !== props.value) {
                props.onChange(opt.value);
              }
            }}
            onKeyDown={(event) => {
              if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
                event.preventDefault();
                moveFocus(idx, 1);
              } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
                event.preventDefault();
                moveFocus(idx, -1);
              } else if (event.key === 'Home') {
                event.preventDefault();
                moveFocus(props.options.length - 1, 1);
              } else if (event.key === 'End') {
                event.preventDefault();
                moveFocus(0, -1);
              }
            }}
          >
            {opt.icon}
            {opt.label ? <span>{opt.label}</span> : null}
          </button>
        );
      })}
    </div>
  );
}

export function SpotlightSurface(
  props: ComponentProps<'div'> & { active?: boolean }
): JSX.Element {
  const { active, className, onPointerMove, ...rest } = props;
  const classes = ['dd-spotlight-card', active ? 'active' : '', className ?? '']
    .filter(Boolean)
    .join(' ');

  return (
    <div
      {...rest}
      className={classes}
      data-active={active ? 'true' : undefined}
      onPointerMove={(event) => {
        const rect = event.currentTarget.getBoundingClientRect();
        event.currentTarget.style.setProperty('--spot-x', `${Math.round(event.clientX - rect.left)}px`);
        event.currentTarget.style.setProperty('--spot-y', `${Math.round(event.clientY - rect.top)}px`);
        onPointerMove?.(event);
      }}
    />
  );
}

export function ConfirmAction(props: {
  label?: ReactNode;
  confirmLabel?: ReactNode;
  icon?: ReactNode;
  onConfirm: () => void | Promise<unknown>;
  disabled?: boolean;
  size?: 'sm' | 'md';
  tip?: string;
}): JSX.Element {
  const t = useT();
  const [armed, setArmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const btnRef = useRef<HTMLButtonElement>(null);
  const timerRef = useRef<number>(0);

  useEffect(() => {
    if (!armed) return undefined;
    timerRef.current = window.setTimeout(() => setArmed(false), 3000);

    const onPointerDown = (event: PointerEvent) => {
      if (btnRef.current?.contains(event.target as Node | null)) return;
      setArmed(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.stopPropagation();
        setArmed(false);
      }
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      window.clearTimeout(timerRef.current);
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('keydown', onKeyDown, true);
    };
  }, [armed]);

  const handleClick = async () => {
    if (props.disabled || busy) return;
    if (!armed) {
      setArmed(true);
      return;
    }
    window.clearTimeout(timerRef.current);
    setBusy(true);
    try {
      await props.onConfirm();
    } finally {
      setBusy(false);
      setArmed(false);
    }
  };

  const iconOnly = !armed && !props.label;
  const classes = [
    'emu-btn',
    'dd-confirm-btn',
    armed ? 'danger is-armed' : 'danger ghost',
    props.size === 'sm' ? 'sm' : '',
    iconOnly ? 'icon-only' : ''
  ]
    .filter(Boolean)
    .join(' ');

  const accessibleLabel = armed
    ? typeof props.confirmLabel === 'string'
      ? props.confirmLabel
      : t('Confirm?')
    : props.tip ?? (typeof props.label === 'string' ? props.label : t('Delete'));

  return (
    <button
      ref={btnRef}
      type="button"
      className={classes}
      disabled={props.disabled || busy}
      aria-label={accessibleLabel}
      data-tip={armed ? undefined : props.tip}
      onClick={() => {
        void handleClick();
      }}
    >
      {busy ? (
        <Loader2 size={13} className="spin" aria-hidden="true" />
      ) : armed ? (
        <AlertTriangle size={13} aria-hidden="true" />
      ) : (
        props.icon ?? <Trash2 size={13} aria-hidden="true" />
      )}
      {armed ? <span>{props.confirmLabel ?? t('Confirm?')}</span> : props.label ? <span>{props.label}</span> : null}
    </button>
  );
}

function roundToStep(raw: number, min: number, max: number, step: number): number {
  const clamped = Math.min(max, Math.max(min, raw));
  const decimals = step.toString().includes('.') ? step.toString().split('.')[1].length : 0;
  const snapped = Math.round((clamped - min) / step) * step + min;
  return Number(Math.min(max, Math.max(min, snapped)).toFixed(decimals));
}

export function ScrubField(props: {
  label: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  unit?: string;
  onChange: (next: number) => void;
  disabled?: boolean;
}): JSX.Element {
  const { label, value, min, max, step = 1, unit = '', onChange, disabled } = props;
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState('');
  const [scrubbing, setScrubbing] = useState(false);
  const dragRef = useRef<{ startX: number; startVal: number; moved: boolean } | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  const pct = max > min ? Math.max(0, Math.min(100, ((value - min) / (max - min)) * 100)) : 0;
  const decimals = step.toString().includes('.') ? step.toString().split('.')[1].length : 0;
  const formatted = Number.isFinite(value) ? value.toFixed(decimals) : '0';

  const commitDraft = () => {
    setEditing(false);
    const parsed = Number(draft);
    if (Number.isFinite(parsed)) {
      const next = roundToStep(parsed, min, max, step);
      if (next !== value) onChange(next);
    }
  };

  const openEditor = () => {
    if (disabled) return;
    setDraft(formatted);
    setEditing(true);
    window.requestAnimationFrame(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    });
  };

  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (disabled || editing || event.button !== 0) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    dragRef.current = { startX: event.clientX, startVal: value, moved: false };
    setScrubbing(true);
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || disabled) return;
    const dx = event.clientX - drag.startX;
    if (Math.abs(dx) > 2) drag.moved = true;
    const span = Math.max(120, event.currentTarget.offsetWidth * 1.4);
    const mult = event.shiftKey ? 5 : event.altKey ? 0.2 : 1;
    const delta = (dx / span) * (max - min) * mult;
    const next = roundToStep(drag.startVal + delta, min, max, step);
    if (next !== value) onChange(next);
  };

  const endPointer = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag) return;
    dragRef.current = null;
    setScrubbing(false);
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
  };

  return (
    <div
      className={`dd-scrub${scrubbing ? ' is-scrubbing' : ''}${disabled ? ' is-disabled' : ''}`}
      style={{ '--fill': `${pct}%` } as CSSProperties}
      role="spinbutton"
      tabIndex={disabled || editing ? -1 : 0}
      aria-label={label}
      aria-valuenow={value}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-disabled={disabled || undefined}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={endPointer}
      onPointerCancel={endPointer}
      onDoubleClick={openEditor}
      onKeyDown={(event) => {
        if (disabled || editing) return;
        const mult = event.shiftKey ? 10 : event.altKey ? 0.1 : 1;
        if (event.key === 'ArrowRight' || event.key === 'ArrowUp') {
          event.preventDefault();
          onChange(roundToStep(value + step * mult, min, max, step));
        } else if (event.key === 'ArrowLeft' || event.key === 'ArrowDown') {
          event.preventDefault();
          onChange(roundToStep(value - step * mult, min, max, step));
        } else if (event.key === 'Home') {
          event.preventDefault();
          onChange(min);
        } else if (event.key === 'End') {
          event.preventDefault();
          onChange(max);
        } else if (event.key === 'Enter') {
          event.preventDefault();
          openEditor();
        }
      }}
    >
      <span className="dd-scrub-label">{label}</span>
      {editing ? (
        <input
          ref={inputRef}
          type="number"
          className="dd-scrub-input mono"
          min={min}
          max={max}
          step={step}
          value={draft}
          aria-label={label}
          onChange={(event) => setDraft(event.target.value)}
          onBlur={commitDraft}
          onKeyDown={(event) => {
            if (event.key === 'Enter') {
              event.preventDefault();
              commitDraft();
            } else if (event.key === 'Escape') {
              event.preventDefault();
              event.stopPropagation();
              setEditing(false);
            }
          }}
        />
      ) : (
        <output className="dd-scrub-val mono">
          {formatted}
          {unit ? <small>{unit}</small> : null}
        </output>
      )}
    </div>
  );
}

export function CopyButton(props: {
  value: string | (() => string);
  label?: ReactNode;
  copiedLabel?: ReactNode;
  size?: 'sm' | 'md';
  className?: string;
  tip?: string;
}): JSX.Element {
  const t = useT();
  const [copied, setCopied] = useState(false);
  const [copyCount, setCopyCount] = useState(0);
  const timerRef = useRef<number>(0);

  useEffect(() => {
    return () => {
      if (timerRef.current) window.clearTimeout(timerRef.current);
    };
  }, []);

  const handleCopy = async () => {
    const textToCopy = typeof props.value === 'function' ? props.value() : props.value;
    try {
      await navigator.clipboard.writeText(textToCopy);
    } catch {
      const area = document.createElement('textarea');
      area.value = textToCopy;
      area.style.position = 'fixed';
      area.style.opacity = '0';
      document.body.appendChild(area);
      area.select();
      try {
        document.execCommand('copy');
      } catch {
        /* ignore */
      }
      document.body.removeChild(area);
    }
    setCopied(true);
    setCopyCount((n) => n + 1);
    if (timerRef.current) window.clearTimeout(timerRef.current);
    timerRef.current = window.setTimeout(() => {
      setCopied(false);
      timerRef.current = 0;
    }, 1600);
  };

  const hasLabel = props.label !== undefined && props.label !== null;
  const classes = [
    'emu-btn',
    'dd-copy-btn',
    !hasLabel ? 'ghost icon-only' : '',
    props.size === 'sm' ? 'sm' : '',
    props.className ?? ''
  ]
    .filter(Boolean)
    .join(' ');

  const statusMsg = typeof props.copiedLabel === 'string' ? props.copiedLabel : t('Copied');
  /* Alternate trailing NBSP on repeat clicks so assistive tech re-announces */
  const liveAnnouncement = copyCount === 0 ? '' : copyCount % 2 === 0 ? `${statusMsg}\u00A0` : statusMsg;
  const accessibleName = props.tip ?? (typeof props.label === 'string' ? props.label : t('Copy'));

  return (
    <span className="dd-copy-wrap">
      <button
        type="button"
        className={classes}
        aria-label={hasLabel ? undefined : accessibleName}
        data-tip={props.tip}
        data-copied={copied ? 'true' : undefined}
        onClick={() => {
          void handleCopy();
        }}
      >
        <span className="dd-icon-swap" aria-hidden="true">
          <Copy size={13} className="dd-icon-copy" />
          <Check size={13} className="dd-icon-check" />
        </span>
        {hasLabel ? <span>{copied ? (props.copiedLabel ?? t('Copied')) : props.label}</span> : null}
      </button>
      <span role="status" aria-live="polite" className={copied ? 'dd-copy-status is-visible' : 'dd-copy-status'}>
        {liveAnnouncement}
      </span>
    </span>
  );
}

/* ------------------------------------------------------------------- select */

export type SelectOption = { value: string; label: string };

type SelectBox = { left: number; top: number; width: number; maxHeight: number; flip: boolean };

const OPT_ROW = 28;
const POP_PAD = 10;
const POP_GAP = 4;
const POP_MAX = 280;
const POP_MIN_W = 180;
const POP_MAX_W = 560;
const VIEW_MARGIN = 8;

let closeOpenSelect: (() => void) | null = null;

function fold(value: string): string {
  return value.normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase();
}

export function Select(props: {
  value: string;
  options: SelectOption[];
  onChange: (value: string) => void;
  placeholder?: string;
  disabled?: boolean;
  ariaLabel?: string;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const [box, setBox] = useState<SelectBox | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const typed = useRef('');
  const typedTimer = useRef<number | null>(null);
  const pendingActive = useRef<number | null>(null);
  const measured = useRef(false);
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, '');
  const listId = `emu-select-list-${uid}`;
  const optionId = (index: number) => `emu-select-opt-${uid}-${index}`;

  useTrackOverlay(open);

  const { options, value } = props;
  const selectedIndex = options.findIndex((option) => option.value === value);
  const display = selectedIndex >= 0 ? t(options[selectedIndex].label) : (props.placeholder ?? value);
  const muted = selectedIndex < 0;

  const widestLabel = (): number => {
    const list = listRef.current;
    const sample = list?.firstElementChild?.firstElementChild as HTMLElement | null;
    const ctx = sample ? document.createElement('canvas').getContext('2d') : null;
    if (!list || !sample || !ctx) return 0;
    const cs = getComputedStyle(sample);
    ctx.font = `${cs.fontStyle} ${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
    let widest = 0;
    for (const row of list.children) {
      const label = row.firstElementChild as HTMLElement | null;
      if (label) widest = Math.max(widest, ctx.measureText(label.textContent || '').width);
    }
    return widest;
  };

  const place = (measure: boolean): boolean => {
    const trigger = triggerRef.current;
    if (!trigger) return false;
    const rect = trigger.getBoundingClientRect();
    if (rect.bottom < 0 || rect.top > window.innerHeight) return false;

    const content = measure ? Math.ceil(widestLabel()) + 47 : 0;
    const width = Math.round(
      Math.min(Math.max(rect.width, POP_MIN_W, content), POP_MAX_W, window.innerWidth - VIEW_MARGIN * 2)
    );
    const wanted = Math.min(POP_MAX, options.length * OPT_ROW + POP_PAD);
    const below = window.innerHeight - rect.bottom - POP_GAP - VIEW_MARGIN;
    const above = rect.top - POP_GAP - VIEW_MARGIN;
    const flip = below < Math.min(wanted, 180) && above > below;
    const maxHeight = Math.max(OPT_ROW + POP_PAD, Math.min(wanted, flip ? above : below));
    const left = Math.max(VIEW_MARGIN, Math.min(rect.left, window.innerWidth - width - VIEW_MARGIN));
    const top = flip
      ? Math.max(VIEW_MARGIN, rect.top - POP_GAP - maxHeight)
      : Math.min(rect.bottom + POP_GAP, window.innerHeight - VIEW_MARGIN - maxHeight);
    const next: SelectBox = { left, top, width, maxHeight, flip };
    setBox((prev) =>
      prev &&
      prev.left === next.left &&
      prev.top === next.top &&
      prev.width === next.width &&
      prev.maxHeight === next.maxHeight &&
      prev.flip === next.flip
        ? prev
        : next
    );
    return true;
  };

  const ensureVisible = () => {
    const list = listRef.current;
    const row = list?.children[active] as HTMLElement | undefined;
    if (!list || !row) return;
    if (row.offsetTop < list.scrollTop) list.scrollTop = row.offsetTop;
    else if (row.offsetTop + row.offsetHeight > list.scrollTop + list.clientHeight) {
      list.scrollTop = row.offsetTop + row.offsetHeight - list.clientHeight;
    }
  };

  const commit = (index: number) => {
    const option = options[index];
    setOpen(false);
    triggerRef.current?.focus();
    if (option && option.value !== value) props.onChange(option.value);
  };

  const typeahead = (key: string) => {
    typed.current += fold(key);
    if (typedTimer.current !== null) window.clearTimeout(typedTimer.current);
    typedTimer.current = window.setTimeout(() => {
      typed.current = '';
      typedTimer.current = null;
    }, 700);
    const needle = typed.current;
    for (let step = 1; step <= options.length; step += 1) {
      const index = (active + step) % options.length;
      if (fold(options[index].label).startsWith(needle)) {
        setActive(index);
        if (!open) {
          pendingActive.current = index;
          setOpen(true);
        }
        return;
      }
    }
  };

  useLayoutEffect(() => {
    if (!open) {
      measured.current = false;
      return;
    }
    setActive(pendingActive.current ?? (selectedIndex >= 0 ? selectedIndex : 0));
    pendingActive.current = null;
    place(false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  useLayoutEffect(() => {
    if (!open) return;
    /* Promote popup into Top Layer so it renders above `<dialog>` modals and
       escapes any ancestor `overflow: hidden` or `contain: paint`. */
    const pop = popRef.current;
    if (pop && 'showPopover' in pop && !pop.matches(':popover-open')) {
      try {
        pop.showPopover();
      } catch {
        /* fallback to fixed z-index */
      }
    }
    if (measured.current || !listRef.current) return;
    measured.current = true;
    place(true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, box?.width, box?.maxHeight]);

  useLayoutEffect(() => {
    if (open) ensureVisible();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, active, box?.maxHeight]);

  useEffect(() => {
    if (props.disabled) setOpen(false);
  }, [props.disabled]);

  useEffect(() => {
    if (!open) return undefined;
    const closer = () => setOpen(false);
    if (closeOpenSelect && closeOpenSelect !== closer) closeOpenSelect();
    closeOpenSelect = closer;

    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (target && (triggerRef.current?.contains(target) || popRef.current?.contains(target))) return;
      setOpen(false);
    };
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
    };
    const onViewport = (event: Event) => {
      const target = event.target;
      if (target instanceof Node && popRef.current?.contains(target)) return;
      if (!place(true)) setOpen(false);
    };

    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('keydown', onEscape, true);
    window.addEventListener('resize', onViewport);
    window.addEventListener('scroll', onViewport, true);
    return () => {
      if (closeOpenSelect === closer) closeOpenSelect = null;
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('keydown', onEscape, true);
      window.removeEventListener('resize', onViewport);
      window.removeEventListener('scroll', onViewport, true);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const onKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>) => {
    if (props.disabled || options.length === 0) return;
    const last = options.length - 1;
    switch (event.key) {
      case 'ArrowDown':
        event.preventDefault();
        if (open) setActive((index) => Math.min(last, index + 1));
        else {
          setActive(selectedIndex >= 0 ? selectedIndex : 0);
          setOpen(true);
        }
        return;
      case 'ArrowUp':
        event.preventDefault();
        if (open) setActive((index) => Math.max(0, index - 1));
        else {
          setActive(selectedIndex >= 0 ? selectedIndex : 0);
          setOpen(true);
        }
        return;
      case 'Home':
        if (open) {
          event.preventDefault();
          setActive(0);
        }
        return;
      case 'End':
        if (open) {
          event.preventDefault();
          setActive(last);
        }
        return;
      case 'Enter':
      case ' ':
        if (open) {
          event.preventDefault();
          commit(active);
        }
        return;
      case 'Escape':
        if (open) {
          event.preventDefault();
          event.stopPropagation();
          setOpen(false);
        }
        return;
      case 'Tab':
        if (open) setOpen(false);
        return;
      default:
        if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) typeahead(event.key);
    }
  };

  /* Portal inside the enclosing `<dialog>` if rendered within a modal so
     `showModal()` inertness never blocks pointer interaction on options. */
  const portalHost = triggerRef.current?.closest('dialog') ?? document.body;
  const popAttr = { popover: 'manual' } as Record<string, string>;

  return (
    <>
      <button
        type="button"
        ref={triggerRef}
        className={muted ? 'emu-select empty' : 'emu-select'}
        role="combobox"
        aria-expanded={open}
        aria-haspopup="listbox"
        aria-controls={listId}
        aria-activedescendant={open && options.length > 0 ? optionId(active) : undefined}
        aria-label={props.ariaLabel}
        data-tip={display ?? undefined}
        disabled={props.disabled}
        onClick={() => setOpen((value_) => (options.length === 0 ? false : !value_))}
        onKeyDown={onKeyDown}
        onBlur={() => setOpen(false)}
      >
        <span>{display ?? ''}</span>
        <ChevronDown size={14} aria-hidden="true" />
      </button>
      {open && box && options.length > 0
        ? createPortal(
            <div
              className="emu-select-pop"
              ref={popRef}
              data-side={box.flip ? 'top' : 'bottom'}
              style={{ left: box.left, top: box.top, width: box.width, maxHeight: box.maxHeight }}
              {...popAttr}
              onPointerDown={(event) => event.preventDefault()}
            >
              <div className="emu-select-list" id={listId} ref={listRef} role="listbox" aria-label={props.ariaLabel}>
                {options.map((option, index) => (
                  <div
                    key={`${index}-${option.value}`}
                    id={optionId(index)}
                    role="option"
                    aria-selected={option.value === value}
                    className={index === active ? 'emu-select-opt active' : 'emu-select-opt'}
                    onPointerDown={(event) => event.preventDefault()}
                    onMouseEnter={() => setActive(index)}
                    onClick={() => commit(index)}
                  >
                    <span className="emu-select-opt-label">{t(option.label)}</span>
                    {option.value === value ? <Check size={13} aria-hidden="true" /> : null}
                  </div>
                ))}
              </div>
            </div>,
            portalHost
          )
        : null}
    </>
  );
}
