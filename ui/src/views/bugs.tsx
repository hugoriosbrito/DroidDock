/* Bugs tab: one click collects the four-member bundle (screenshot, logcat,
   dumpsys and device info) around a user-written action timeline. The logcat
   buffer shown here is the one the shell already keeps in memory. */

import { useEffect, useState } from 'react';
import { Bug, Download, Plus, ScrollText, Timer, Trash2, X } from 'lucide-react';
import { ConfirmAction, CopyButton, Empty, Kv, Panel, Select, StatefulButton, Toolbar, bytes } from '../components/kit';
import { api } from '../lib/api';
import { localeTag, useT } from '../lib/i18n';
import type { BugBundle, LogItem, ViewProps } from '../lib/types';

export type BugsProps = ViewProps & {
  onAction: (text: string) => void;
  lines: LogItem[];
};

/** Capture windows offered by the selector, in seconds. */
const SECONDS = [5, 10, 15, 30, 60];
/** Timeline entries kept in memory. */
const MAX_ACTIONS = 200;
/** How many buffered logcat lines are previewed. */
const TAIL = 40;

/** Local wall-clock stamp for one timeline entry. */
function stamp(): string {
  return new Date().toLocaleTimeString(localeTag());
}

/** One logcat line in the `timestamp level message` shape the export uses. */
function formatLine(line: LogItem): string {
  return `${line.timestamp} ${line.level} ${line.message}`;
}

export function BugsView(props: BugsProps) {
  const t = useT();
  const { serial, lines, notify, onAction } = props;
  const [seconds, setSeconds] = useState(15);
  const [actions, setActions] = useState<string[]>([]);
  const [draft, setDraft] = useState('');
  const [bundle, setBundle] = useState<BugBundle | null>(null);
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');

  // A bundle is a reading of one device; it must not outlive a serial switch.
  useEffect(() => {
    setBundle(null);
  }, [serial]);

  const addAction = () => {
    const label = draft.trim() || t('manual marker');
    setActions((current) => [...current, `${stamp()} ${label}`].slice(-MAX_ACTIONS));
    setDraft('');
  };

  /** Runs the real capture; the bundle only ever shows what the backend returned. */
  const capture = async () => {
    if (!serial) return;
    setBusy(t('Capturing bug…'));
    setError('');
    try {
      const next = await api.bugCapture(serial, seconds, actions);
      setBundle(next);
      onAction('bug capture -> ' + next.path);
      notify('info', t('Bug saved to {path}', { path: next.path }));
    } catch (issue) {
      const message = String(issue);
      setError(message);
      notify('error', message);
      throw issue;
    } finally {
      setBusy('');
    }
  };

  const exportLogcat = async () => {
    setBusy(t('Exporting logcat…'));
    setError('');
    try {
      const path = await api.exportLogcat(lines.map(formatLine), 'droiddock-bug-' + Date.now() + '.log');
      onAction(`logcat export -> ${path}`);
      notify('info', t('Logcat exported: {path}', { path }));
    } catch (issue) {
      const message = String(issue);
      setError(message);
      notify('error', message);
      throw issue;
    } finally {
      setBusy('');
    }
  };

  if (!serial) {
    return (
      <div className="vw-grid vd-fit">
        <Panel title={t('Bugs')} icon={<Bug size={15} />} className="vd-grow">
          <div className="dd-inset-frame">
            <Empty text={t('Select a device to capture a bug.')} />
          </div>
        </Panel>
      </div>
    );
  }

  const tail = lines.slice(-TAIL);

  return (
    <div className="vw-grid vd-fit">
      <Toolbar>
        <StatefulButton variant="primary" disabled={!!busy} onAction={() => capture()}>
          <Bug size={13} /> {t('Capture Bug')}
        </StatefulButton>
        <StatefulButton variant="ghost" disabled={!!busy || lines.length === 0} onAction={() => exportLogcat()}>
          <Download size={13} /> {t('Export logcat')}
        </StatefulButton>
        <span className="vw-toolbar-sep" aria-hidden="true" />
        <label className="vw-inline-field">
          <span>{t('Capture window')}</span>
          <Select
            ariaLabel={t('Capture window')}
            value={String(seconds)}
            onChange={(value) => setSeconds(Number(value))}
            options={SECONDS.map((value) => ({ value: String(value), label: `${value} s` }))}
          />
        </label>
        <span className="vw-toolbar-spacer" />
        {busy ? <span className="vw-status warn">{busy}</span> : bundle ? <span className="vw-status live">{t('Bundle ready')}</span> : null}
      </Toolbar>

      {error ? <p className="vw-error">{error}</p> : null}

      <div className="vw-grid two vd-fill vd-grow">
        <Panel
          title={t('Bug bundle')}
          icon={<Bug size={15} />}
          className="vd-panel"
          actions={bundle ? <span className="vw-inline-count"><b>{bundle.members.length}</b> {t('members')}</span> : null}
        >
          {!bundle ? (
            <div className="dd-inset-frame">
              <Empty text={t('No bundle yet. Capture one to start.')} />
            </div>
          ) : (
            <div className="vd-body vw-scroll">
              <div className="vw-inline-counts">
                <span className="vw-inline-count"><b>{bytes(bundle.bytes)}</b> {t('size')}</span>
                <span className="vw-inline-count"><b>{bundle.seconds}</b> s</span>
                <span className="vw-inline-count"><b>{bundle.members.length}</b> {t('members')}</span>
              </div>
              <Kv
                rows={[
                  [t('Path'), <span key="path" className="mono vw-out-inline">{bundle.path}</span>]
                ]}
              />
              <ul className="vw-list compact">
                {bundle.members.map((member, index) => (
                  <li key={`${member}-${index}`} className="vw-row vw-member-row">
                    <span className="mono vw-ellipsis" data-tip={member}>{member}</span>
                    <CopyButton size="sm" value={member} tip={t('Copy path')} />
                  </li>
                ))}
              </ul>
              {bundle.note ? <p className="vw-note">{bundle.note}</p> : null}
            </div>
          )}
        </Panel>

        <Panel
          title={t('Action timeline')}
          icon={<Timer size={15} />}
          className="vd-panel"
          actions={
            <>
              <span className="vw-inline-count"><b>{actions.length}</b> / {MAX_ACTIONS}</span>
              <ConfirmAction
                size="sm"
                icon={<Trash2 size={12} />}
                confirmLabel={t('Confirm?')}
                tip={t('Clear timeline')}
                disabled={actions.length === 0}
                onConfirm={() => setActions([])}
              />
            </>
          }
        >
          <div className="vd-form-row">
            <input
              aria-label={t('Add action')}
              value={draft}
              placeholder={t('e.g. opened the login screen')}
              onChange={(event) => setDraft(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Enter') addAction();
              }}
            />
            <button type="button" className="emu-btn" onClick={addAction}>
              <Plus size={13} /> {t('Add action')}
            </button>
          </div>
          {actions.length === 0 ? (
            <p className="vw-note">{t('No actions recorded.')}</p>
          ) : (
            <div className="vw-scroll">
              <ul className="vw-list compact">
                {actions.map((entry, index) => (
                  <li key={`${entry}-${index}`} className="vw-row vw-timeline-row">
                    <span className="mono vw-ellipsis">{entry}</span>
                    <button
                      type="button"
                      className="emu-btn ghost danger icon-only sm"
                      aria-label={t('Remove entry')}
                      data-tip={t('Remove entry')}
                      onClick={() => setActions((current) => current.filter((_, i) => i !== index))}
                    >
                      <X size={12} />
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </Panel>
      </div>

      <Panel
        title={t('Logcat buffer')}
        icon={<ScrollText size={15} />}
        className="vd-shrink"
        actions={
          <>
            <span className="vw-inline-count"><b>{lines.length}</b> {t('lines')}</span>
            <StatefulButton variant="ghost" size="sm" disabled={!!busy || lines.length === 0} onAction={() => exportLogcat()}>
              <Download size={13} /> {t('Export')}
            </StatefulButton>
          </>
        }
      >
        {lines.length === 0 ? (
          <p className="vw-note">{t('The logcat buffer is empty. Start it on the Logcat tab.')}</p>
        ) : (
          <pre className="mono vw-out capped" role="log">{`${TAIL} ${t('most recent lines')}\n${tail.map((line) => `${line.level} ${line.message}`).join('\n')}`}</pre>
        )}
      </Panel>
    </div>
  );
}
