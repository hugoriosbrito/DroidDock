import type { JSX } from 'react';
import { Download, Loader2 } from 'lucide-react';
import { api } from '../lib/api';
import { localeTag, useT } from '../lib/i18n';
import type { AppUpdate } from '../lib/types';
import { Bar, Button, bytes } from './kit';

const percentOf = (update: AppUpdate): number =>
  update.size > 0 ? Math.floor((update.received / update.size) * 100) : 0;

const inProgress = (update: AppUpdate): boolean => update.phase === 'downloading' || update.phase === 'installing';

export function UpdateButton(props: { update: AppUpdate | null; onOpen: () => void }): JSX.Element | null {
  const t = useT();
  const { update, onOpen } = props;
  if (!update?.version) return null;
  return (
    <Button
      variant="primary"
      size="sm"
      className="update-btn"
      data-tip={t('DroidDock {version} is available', { version: update.version })}
      onClick={onOpen}
    >
      {inProgress(update) ? <Loader2 size={12} className="spin" /> : <Download size={12} />}
      {update.phase === 'downloading' ? `${percentOf(update)}%` : t('Update')}
    </Button>
  );
}

export function UpdateSection(props: {
  update: AppUpdate;
  recording: boolean;
  onError: (message: string) => void;
}): JSX.Element {
  const t = useT();
  const { update, recording, onError } = props;
  const version = update.version ?? '';
  const run = (action: () => Promise<void>) => void action().catch((issue) => onError(String(issue)));

  const headline = {
    unknown: t('Updates were not checked yet.'),
    checking: t('Checking for updates…'),
    current: t('You have the latest version.'),
    available: t('Version {version} is available, {size}.', { version, size: bytes(update.size) }),
    downloading: t('Downloading version {version}, {percent}%.', { version, percent: percentOf(update) }),
    installing: t('Installing version {version}. DroidDock opens again on its own.', { version })
  }[update.phase];

  const detail = update.failure
    ? t(update.failure.step === 'check' ? 'Could not check for updates. {error}' : 'Could not update. {error}', {
        error: update.failure.reason
      })
    : update.phase === 'current' && update.checkedAt
      ? t('Checked on {when}', {
          when: new Date(update.checkedAt * 1000).toLocaleString(localeTag(), { dateStyle: 'short', timeStyle: 'short' })
        })
      : version && recording
        ? t('Finish the recording to update.')
        : version && update.phase !== 'installing'
          ? t('DroidDock closes, installs the new version and opens again. The mirror stops during the update.')
          : '';

  return (
    <div className="set-sec">
      <span className="set-label">{t('Updates')}</span>
      <div className="set-rows">
        <div className="status-row">
          <span>{t('Installed version')}</span>
          <b className="mono">
            <span className="status-val">{update.current}</span>
          </b>
        </div>
        <p className="update-headline" role="status">
          {headline}
        </p>
        {inProgress(update) ? <Bar percent={update.phase === 'installing' ? 100 : percentOf(update)} /> : null}
        {detail ? <p className={update.failure ? 'vw-note update-failure' : 'vw-note'}>{detail}</p> : null}
      </div>
      <div className="vw-row-flex">
        {version ? (
          <Button
            variant="primary"
            disabled={recording || inProgress(update)}
            onClick={() => run(api.installUpdate)}
          >
            <Download size={13} /> {t('Update now')}
          </Button>
        ) : (
          <Button
            variant="ghost"
            disabled={update.phase === 'checking'}
            onClick={() => run(() => api.checkForUpdates(true))}
          >
            {t('Check for updates')}
          </Button>
        )}
        <Button variant="ghost" onClick={() => run(api.openReleasePage)}>
          {t("See what's new")}
        </Button>
      </div>
    </div>
  );
}
