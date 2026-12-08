/* Android Auto panel. Availability is decided only from what the device and the
   SDK catalog actually report: the package list, ro.build.characteristics,
   `pm list features` and the real sdkmanager catalog. A failed probe is shown
   as a failed probe. It is never turned into a hopeful "available". */

import { useCallback, useEffect, useMemo, useState } from 'react';
import { Car, Check, ChevronRight, CircleAlert, RefreshCw, TriangleAlert } from 'lucide-react';
import { CopyButton, Empty, Kv, Panel, StatefulButton, text } from '../components/kit';
import { api } from '../lib/api';
import { useT } from '../lib/i18n';
import { fetchPackagesCached, getCachedPackages } from './workspace';
import type { Catalog, PkgInfo, ViewProps } from '../lib/types';

type Probe = { label: string; message: string };

const AUTO_PACKAGE = /gearhead|androidauto/i;
const AUTO_FEATURE = /android\.hardware\.type\.automotive|com\.google\.android\.projection/i;
const AUTOMOTIVE_IMAGE = /automotive/i;
const INSTALL_HINT = 'sdkmanager "system-images;android-35;android-automotive;x86_64"';

function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export type AndroidAutoProps = ViewProps & { onAction: (text: string) => void };

export function AndroidAutoView(props: AndroidAutoProps) {
  const t = useT();
  const { serial, notify, onAction } = props;

  const [packages, setPackages] = useState<PkgInfo[] | null>(() => getCachedPackages(serial) ?? null);
  const [characteristics, setCharacteristics] = useState<string | null>(null);
  const [features, setFeatures] = useState<string | null>(null);
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [problems, setProblems] = useState<Probe[]>([]);
  const [busy, setBusy] = useState(false);

  const verify = useCallback(
    async (forcePkg = false) => {
      if (!serial) return;
      setBusy(true);
      const failed: Probe[] = [];
      const results = await Promise.allSettled([
        fetchPackagesCached(serial, forcePkg),
        api.shell(serial, 'getprop ro.build.characteristics'),
        api.shell(serial, 'pm list features'),
        api.catalogList()
      ]);
      const [pkgResult, charResult, featureResult, catalogResult] = results;
      if (pkgResult.status === 'fulfilled') {
        setPackages(pkgResult.value);
      } else {
        setPackages(null);
        failed.push({ label: 'pkg_list', message: describe(pkgResult.reason) });
      }
      if (charResult.status === 'fulfilled') {
        setCharacteristics(charResult.value);
      } else {
        setCharacteristics(null);
        failed.push({ label: 'getprop ro.build.characteristics', message: describe(charResult.reason) });
      }
      if (featureResult.status === 'fulfilled') {
        setFeatures(featureResult.value);
      } else {
        setFeatures(null);
        failed.push({ label: 'pm list features', message: describe(featureResult.reason) });
      }
      if (catalogResult.status === 'fulfilled') {
        setCatalog(catalogResult.value);
      } else {
        setCatalog(null);
        failed.push({ label: 'catalog_list', message: describe(catalogResult.reason) });
      }
      setProblems(failed);
      setBusy(false);
      onAction(t('Android Auto: check ran ({n} reading(s) failed)', { n: failed.length }));
      if (failed.length > 0) notify('error', t('Android Auto: failed on {list}.', { list: failed.map((item) => item.label).join(', ') }));
    },
    [serial, notify, onAction]
  );

  useEffect(() => {
    setPackages(getCachedPackages(serial) ?? null);
    setCharacteristics(null);
    setFeatures(null);
    setCatalog(null);
    setProblems([]);
    void verify(false);
  }, [serial, verify]);

  const autoPackages = useMemo(() => (packages ?? []).filter((item) => AUTO_PACKAGE.test(item.package)), [packages]);
  const featureLines = useMemo(
    () =>
      (features ?? '')
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter((line) => line.length > 0),
    [features]
  );
  const autoFeatures = useMemo(() => featureLines.filter((line) => AUTO_FEATURE.test(line)), [featureLines]);
  const automotiveImages = useMemo(
    () => (catalog?.images ?? []).filter((item) => AUTOMOTIVE_IMAGE.test(`${item.path} ${item.variant}`)),
    [catalog]
  );

  const characteristicsValue = (characteristics ?? '').trim();
  const automotiveImage = AUTOMOTIVE_IMAGE.test(characteristicsValue);
  const appInstalled = autoPackages.length > 0;
  const projection = autoFeatures.length > 0;
  const available = appInstalled || automotiveImage || projection;
  const found = [
    appInstalled ? t('Android Auto app installed: {pkgs}', { pkgs: autoPackages.map((item) => item.package).join(', ') }) : '',
    automotiveImage ? t('automotive image running (ro.build.characteristics = {value})', { value: characteristicsValue }) : '',
    projection ? t('Projection features {list}', { list: autoFeatures.join(', ') }) : ''
  ].filter((line) => line.length > 0);

  if (!serial) {
    return (
      <div className="vw-grid vd-fit">
        <Panel title={t('Android Auto')} icon={<Car size={15} />} className="vd-grow">
          <div className="dd-inset-frame">
            <Empty text={t('Select a device to check Android Auto.')} />
          </div>
        </Panel>
      </div>
    );
  }

  return (
    <div className="vw-grid vd-fit">
      <Panel
        title={t('Android Auto')}
        icon={<Car size={15} />}
        className="vd-panel vd-grow"
        actions={
          <>
            <StatefulButton variant="primary" disabled={busy} onAction={() => verify(true)}>
              <RefreshCw size={13} /> {t('Re-check')}
            </StatefulButton>
            <span className="vw-toolbar-sep" aria-hidden="true" />
            <span className={available ? 'vw-status live' : 'vw-status warn'}>
              {available ? t('Available') : t('Unavailable')}
            </span>
          </>
        }
      >
        <div className="vd-body vw-scroll">
          <div className="aa-checks">
            <div className={appInstalled ? 'aa-check ok' : 'aa-check'}>
              {appInstalled ? <Check size={13} /> : <CircleAlert size={13} />}
              <span>{t('Android Auto app')}</span>
              <b className="mono">{packages ? autoPackages.length : '-'}</b>
            </div>
            <div className={automotiveImage ? 'aa-check ok' : 'aa-check'}>
              {automotiveImage ? <Check size={13} /> : <CircleAlert size={13} />}
              <span>{t('Automotive image')}</span>
              <b className="mono">{characteristics !== null ? (automotiveImage ? t('yes') : t('no')) : '-'}</b>
            </div>
            <div className={projection ? 'aa-check ok' : 'aa-check'}>
              {projection ? <Check size={13} /> : <CircleAlert size={13} />}
              <span>{t('Projection features')}</span>
              <b className="mono">{features !== null ? autoFeatures.length : '-'}</b>
            </div>
            <div className={problems.length > 0 ? 'aa-check danger' : 'aa-check ok'}>
              {problems.length > 0 ? <TriangleAlert size={13} /> : <Check size={13} />}
              <span>{t('Failed readings')}</span>
              <b className="mono">{problems.length}</b>
            </div>
          </div>

          {available ? (
            <ul className="aa-found">
              {found.map((line) => (
                <li key={line}>
                  <Check size={12} aria-hidden="true" /> {line}
                </li>
              ))}
            </ul>
          ) : (
            <div className="aa-setup">
              <span className="vw-subhead">{t('To enable Android Auto')}</span>
              <ol>
                <li>
                  {t('Install an automotive system image')}
                  <span className="aa-cmd">
                    <code>{INSTALL_HINT}</code>
                    <CopyButton size="sm" value={INSTALL_HINT} tip={t('Copy command')} />
                  </span>
                </li>
                {automotiveImages.length > 0 ? (
                  <li>
                    {t('The SDK catalog already lists')} {automotiveImages.length} {t('automotive images')}
                    <span className="aa-cmd">
                      <code>{`sdkmanager "${automotiveImages[0].path}"`}</code>
                      <CopyButton size="sm" value={`sdkmanager "${automotiveImages[0].path}"`} tip={t('Copy command')} />
                    </span>
                  </li>
                ) : null}
                <li>{t('Create the AVD with that image and restart the emulator.')}</li>
                <li>{t('On a physical device install the Android Auto app and a compatible head unit.')}</li>
              </ol>
            </div>
          )}

          {problems.length > 0 ? (
            <div className="vw-error">
              <TriangleAlert size={14} />
              <div>
                <b>{t('Failed readings')}</b>
                <ul>
                  {problems.map((problem) => (
                    <li key={problem.label}>
                      <b>{problem.label}</b> {problem.message}
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          ) : null}

          <details className="vw-details">
            <summary>
              {t('What this checks')}
              <ChevronRight size={12} aria-hidden="true" />
            </summary>
            <Kv
              rows={[
                [t('Android Auto packages'), packages ? (appInstalled ? autoPackages.map((item) => item.package).join(', ') : t('none found')) : '-'],
                ['ro.build.characteristics', characteristics !== null ? characteristicsValue || t('empty') : '-'],
                [t('Projection features'), features !== null ? (projection ? autoFeatures.join(', ') : t('none')) : '-'],
                [t('Automotive images in the SDK catalog'), catalog ? (automotiveImages.length > 0 ? automotiveImages.map((item) => item.path).join(', ') : t('none')) : '-'],
                [t('Packages read'), packages ? packages.length : '-'],
                [t('Feature lines read'), features !== null ? featureLines.length : '-'],
                ['Serial', text(serial, '-')]
              ]}
            />
          </details>
        </div>
      </Panel>
    </div>
  );
}
