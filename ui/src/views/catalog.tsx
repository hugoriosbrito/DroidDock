/* Catalog workspace section. A filter rail on the left (with stats, filters and
   compact emulator binary status) and a dense flat table on the right. */
import '../styles/catalog.css';
import { useDeferredValue, useMemo, useState } from 'react';
import type { CSSProperties, ComponentType } from 'react';
import { CircleAlert, Cpu, Download, Plus, RefreshCw, RotateCcw } from 'lucide-react';
import { AvdWizard, type AvdWizardProps } from '../components/avdwizard';
import { Bar, Empty, Pill, Range, SearchField, bytes, text } from '../components/kit';
import { localeTag, useT } from '../lib/i18n';
import type { Avd, Catalog, CatalogImage, CatalogInstallStatus, EmulatorInfo, ViewProps } from '../lib/types';

/* --------------------------------------------------------------- catalog */

export type CatalogProps = ViewProps & {
  catalog: Catalog | null;
  emulator: EmulatorInfo | null;
  install: CatalogInstallStatus | null;
  avds: Avd[];
  onRefreshCatalog: () => void;
  onInstall: (image: string) => void;
  onCreateAvd: (name: string, image: string, device?: string) => void;
};

/** `system-images;android-35;google_apis;x86_64` is the sdkmanager package id.
    The readable name is assembled from that id's own segments; the raw path
    stays visible under it, so nothing is invented and nothing is hidden. */
export function imageName(path: string): string {
  const parts = path.split(';');
  if (parts.length < 4) return path;
  const [, rawApi, variant, abi] = parts;
  const match = /^android-(\d+(?:\.\d+)?)(.*)$/.exec(rawApi);
  const label = match ? `Android ${match[1]}${match[2]}` : rawApi;
  return [label, variant, abi].filter((part) => part !== '').join(' ');
}

/** First numeric run of an api segment: `android-35` → 35, `android-33-ext4` → 33. */
function apiNumber(api: string): number | null {
  const match = /(\d+(?:\.\d+)?)/.exec(api);
  return match ? Number(match[1]) : null;
}

/** Emu-style `key:value` search tokens. */
function matchToken(item: CatalogImage, key: string, value: string): boolean {
  if (value === '') return true;
  switch (key) {
    case 'api': {
      const num = apiNumber(value);
      return num === null ? item.api.toLowerCase() === value : apiNumber(item.api) === num;
    }
    case 'variant':
      return item.variant.toLowerCase() === value || item.variant.toLowerCase().includes(value);
    case 'abi':
      return item.abi.toLowerCase() === value || item.abi.toLowerCase().includes(value);
    case 'state':
      return item.state === value;
    default:
      return `${item.path} ${imageName(item.path)} ${item.desc} ${item.variant} ${item.abi}`
        .toLowerCase()
        .includes(value);
  }
}

type ImageState = CatalogImage['state'];
const CAT_STATES: readonly ImageState[] = ['installed', 'downloading', 'available'];

type CatWizardProps = AvdWizardProps & { initialImage?: string };
const Wizard = AvdWizard as ComponentType<CatWizardProps>;

type CatSortCol = 'default' | 'name' | 'api' | 'size';

function CheckList(props: { items: readonly string[]; sel: Set<string> | null; onToggle: (value: string) => void }) {
  return (
    <div className={props.items.length > 10 ? 'cat-checks scrollable' : 'cat-checks'}>
      {props.items.map((item) => (
        <label key={item} className="cat-check" data-tip={item}>
          <input type="checkbox" checked={!props.sel || props.sel.has(item)} onChange={() => props.onToggle(item)} />
          <span>{item}</span>
        </label>
      ))}
    </div>
  );
}

export function CatalogView(props: CatalogProps) {
  const t = useT();
  const [apiIdx, setApiIdx] = useState<number | null>(null);
  const [variants, setVariants] = useState<Set<string> | null>(null);
  const [abis, setAbis] = useState<Set<string> | null>(null);
  const [states, setStates] = useState<Set<ImageState> | null>(null);
  const [query, setQuery] = useState('');
  const deferredQuery = useDeferredValue(query);
  const [sortCol, setSortCol] = useState<CatSortCol>('default');
  const [sortAsc, setSortAsc] = useState(false);
  const [wizardImage, setWizardImage] = useState<string | null>(null);

  const images = props.catalog?.images ?? [];
  const allVariants = props.catalog?.variantNames ?? [];
  const allAbis = props.catalog?.abis ?? [];

  const apiLevels = useMemo(() => {
    const nums = (props.catalog?.apis ?? [])
      .map(apiNumber)
      .filter((num): num is number => num !== null);
    return Array.from(new Set(nums)).sort((a, b) => a - b);
  }, [props.catalog]);

  const apiSel = apiIdx !== null && apiIdx < apiLevels.length ? apiIdx : null;

  const toggleSet = <T extends string>(
    sel: Set<T> | null,
    all: readonly T[],
    value: T,
    apply: (next: Set<T> | null) => void
  ) => {
    const next = new Set(sel ?? all);
    if (next.has(value)) next.delete(value);
    else next.add(value);
    apply(next.size === all.length ? null : next);
  };

  const collator = useMemo(
    () => new Intl.Collator(localeTag(), { numeric: true, sensitivity: 'base' }),
    [t]
  );

  const toggleSort = (col: Exclude<CatSortCol, 'default'>) => {
    if (sortCol === col) {
      if (sortAsc) {
        setSortCol('default');
        setSortAsc(false);
      } else {
        setSortAsc(true);
      }
    } else {
      setSortCol(col);
      setSortAsc(col === 'name');
    }
  };

  const rows = useMemo(() => {
    const tokens = deferredQuery
      .trim()
      .toLowerCase()
      .split(/\s+/)
      .filter(Boolean)
      .map((tok) => {
        const match = /^(api|variant|abi|state):(.*)$/.exec(tok);
        return match ? { key: match[1], value: match[2] } : { key: '', value: tok };
      });
    const filtered = images.filter(
      (item) =>
        (apiSel === null || apiNumber(item.api) === apiLevels[apiSel]) &&
        (!variants || variants.has(item.variant)) &&
        (!abis || abis.has(item.abi)) &&
        (!states || states.has(item.state)) &&
        tokens.every((tok) => matchToken(item, tok.key, tok.value))
    );
    if (sortCol === 'default') return filtered;
    const mul = sortAsc ? 1 : -1;
    return [...filtered].sort((a, b) => {
      if (sortCol === 'size') return (a.bytes - b.bytes) * mul;
      if (sortCol === 'api') return ((apiNumber(a.api) ?? 0) - (apiNumber(b.api) ?? 0)) * mul;
      return collator.compare(imageName(a.path), imageName(b.path)) * mul;
    });
  }, [images, apiSel, apiLevels, variants, abis, states, deferredQuery, sortCol, sortAsc, collator]);

  const downloading = images.filter((item) => item.state === 'downloading').length;
  const installedPaths = useMemo(
    () => images.filter((item) => item.state === 'installed').map((item) => item.path),
    [images]
  );
  const wizardImages = useMemo(
    () => (wizardImage ? [wizardImage, ...installedPaths.filter((path) => path !== wizardImage)] : installedPaths),
    [installedPaths, wizardImage]
  );

  const resetFilters = () => {
    setApiIdx(null);
    setVariants(null);
    setAbis(null);
    setStates(null);
    setQuery('');
    setSortCol('default');
    setSortAsc(false);
  };

  const loaded = (props.catalog?.images?.length ?? 0) > 0 || Boolean(props.catalog?.parseError);

  return (
    <div className="vw-catalog">
      <div className="cat-panes">
        <aside className="cat-rail">
            <div className="cat-stats">
              <div className="cat-stat">
                <span className="cat-stat-label">{t('Installed')}</span>
                <b>{text(props.catalog?.installed)}</b>
                <small>{bytes(props.catalog?.installedBytes ?? 0)}</small>
              </div>
              <div className="cat-stat">
                <span className="cat-stat-label">{t('Downloading')}</span>
                <b>{downloading}</b>
              </div>
              <div className="cat-stat wide">
                <span className="cat-stat-label">{t('Available')}</span>
                <b>{text(props.catalog?.available)}</b>
                <small>{t('across {n} variants', { n: text(props.catalog?.variants) })}</small>
              </div>
            </div>

            <section className="cat-filter">
              <h3 className="vw-subhead">{t('API level')}</h3>
              <Range
                min={0}
                max={apiLevels.length}
                step={1}
                value={apiSel ?? apiLevels.length}
                disabled={apiLevels.length === 0}
                aria-label={t('API level')}
                data-tip={t('Pick one API level. The far right detent is all')}
                onChange={(index) => setApiIdx(index >= apiLevels.length ? null : index)}
              />
              <div className="cat-range-val">
                {apiSel === null
                  ? apiLevels.length > 0
                    ? `${t('{min} to {max}', { min: apiLevels[0], max: apiLevels[apiLevels.length - 1] })} (${t('all')})`
                    : '-'
                  : String(apiLevels[apiSel])}
              </div>
            </section>

            {allVariants.length > 0 ? (
              <section className="cat-filter">
                <h3 className="vw-subhead">{t('Variant')}</h3>
                <CheckList
                  items={allVariants}
                  sel={variants}
                  onToggle={(value) => toggleSet(variants, allVariants, value, setVariants)}
                />
              </section>
            ) : null}

            {allAbis.length > 0 ? (
              <section className="cat-filter">
                <h3 className="vw-subhead">{t('ABI')}</h3>
                <CheckList
                  items={allAbis}
                  sel={abis}
                  onToggle={(value) => toggleSet(abis, allAbis, value, setAbis)}
                />
              </section>
            ) : null}

            <section className="cat-filter">
              <h3 className="vw-subhead">{t('State')}</h3>
              <div className="cat-checks">
                {CAT_STATES.map((state) => (
                  <label key={state} className="cat-check">
                    <input
                      type="checkbox"
                      checked={!states || states.has(state)}
                      onChange={() => toggleSet(states, CAT_STATES, state, setStates)}
                    />
                    <span>{t(state)}</span>
                  </label>
                ))}
              </div>
            </section>

            <button type="button" className="emu-btn ghost sm cat-reset" onClick={resetFilters}>
              <RotateCcw size={12} /> {t('Reset filters')}
            </button>

            <section className="cat-emu" aria-label={t('Emulator binaries')}>
              <div className="cat-emu-head">
                <Cpu size={12} aria-hidden="true" />
                <span>{t('Emulator')}</span>
                <b className="mono">{text(props.emulator?.version)}</b>
              </div>
              {props.emulator?.path ? (
                <small className="mono cat-emu-path" data-tip={props.emulator.path}>
                  {props.emulator.path}
                </small>
              ) : (
                <small className="cat-emu-path">
                  {t(props.emulator?.installed ? 'emulator is present in the SDK' : 'emulator was not found in the SDK')}
                </small>
              )}
              {props.emulator?.note ? <small className="cat-emu-note">{props.emulator.note}</small> : null}
            </section>
          </aside>

          <section className="cat-main">
            <div className="cat-toolbar">
              <SearchField
                value={query}
                onValue={setQuery}
                placeholder={t('Filter images')}
                ariaLabel={t('Search images')}
                clearLabel={t('Clear search')}
                className="cat-search"
              />
              <button
                type="button"
                className="emu-btn ghost"
                data-tip={t('Refresh catalog')}
                aria-label={t('Refresh catalog')}
                onClick={props.onRefreshCatalog}
              >
                <RefreshCw size={13} />
              </button>
              <span className="cat-count">{t('{n} images', { n: rows.length })}</span>
            </div>

            {props.catalog?.parseError ? (
              <p className="hint-error">
                <CircleAlert size={13} /> {t('sdkmanager --list failed: {err}', { err: props.catalog.parseError })}
              </p>
            ) : null}

            {props.install?.running || props.install?.finished ? (
              <div className="vw-install">
                <div className="vw-install-head">
                  <b>{props.install.image || '-'}</b>
                  <Pill tone={props.install.running ? 'accent' : props.install.ok ? 'live' : 'danger'}>
                    {props.install.running ? `${props.install.progress}%` : props.install.ok ? t('done') : t('failed')}
                  </Pill>
                </div>
                <Bar percent={props.install.progress} tone={props.install.ok || props.install.running ? 'ok' : 'warn'} />
                <pre className="mono vw-install-log">
                  {text((props.install.log ?? []).slice(-6).join('\n') || props.install.lastLine)}
                </pre>
              </div>
            ) : null}

            {rows.length === 0 ? (
              <div className="dd-inset-frame">
                {loaded ? (
                  <Empty
                    text={
                      query.trim() || apiSel !== null || variants || abis || states
                        ? t('No image matches these filters.')
                        : t('No system image is installed yet.')
                    }
                  />
                ) : (
                  <Empty text={t('Run Refresh catalog to read sdkmanager.')} />
                )}
              </div>
            ) : (
              <div className="vw-table-wrap cat-table-wrap">
                <table className="nice-table vw-table">
                  <thead>
                    <tr>
                      <th scope="col" className="cat-col-name" aria-sort={sortCol === 'name' ? (sortAsc ? 'ascending' : 'descending') : 'none'}>
                        <button type="button" className="vw-sort" onClick={() => toggleSort('name')}>
                          {t('Name')} {sortCol === 'name' ? (sortAsc ? '↑' : '↓') : ''}
                        </button>
                      </th>
                      <th scope="col" className="cat-num" aria-sort={sortCol === 'api' ? (sortAsc ? 'ascending' : 'descending') : 'none'}>
                        <button type="button" className="vw-sort" onClick={() => toggleSort('api')}>
                          API {sortCol === 'api' ? (sortAsc ? '↑' : '↓') : ''}
                        </button>
                      </th>
                      <th scope="col">{t('Variant')}</th>
                      <th scope="col" className="cat-col-abi">{t('ABI')}</th>
                      <th scope="col" className="cat-num" aria-sort={sortCol === 'size' ? (sortAsc ? 'ascending' : 'descending') : 'none'}>
                        <button type="button" className="vw-sort" onClick={() => toggleSort('size')}>
                          {t('Size')} {sortCol === 'size' ? (sortAsc ? '↑' : '↓') : ''}
                        </button>
                      </th>
                      <th scope="col">{t('State')}</th>
                      <th scope="col" />
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map((item: CatalogImage) => (
                      <tr
                        key={item.path}
                        style={{ contentVisibility: 'auto', containIntrinsicBlockSize: 'auto 2.75rem' } as CSSProperties}
                      >
                        <td>
                          <b>{imageName(item.path)}</b>
                          <small className="mono">{item.path}</small>
                        </td>
                        <td className="mono cat-num">{item.api}</td>
                        <td className="cat-col-variant">{item.variant}</td>
                        <td className="mono cat-col-abi">{item.abi}</td>
                        <td className="mono cat-num">{item.bytes > 0 ? bytes(item.bytes) : '-'}</td>
                        <td>
                          <Pill
                            tone={
                              item.state === 'installed' ? 'accent' : item.state === 'downloading' ? 'cyan' : 'muted'
                            }
                          >
                            {t(item.state)}
                          </Pill>
                        </td>
                        <td className="vw-cell-actions">
                          {item.state === 'installed' ? (
                            <button
                              type="button"
                              className="emu-btn"
                              data-tip={t('Create an AVD from this image')}
                              onClick={() => setWizardImage(item.path)}
                            >
                              <Plus size={13} /> AVD
                            </button>
                          ) : (
                            <button
                              type="button"
                              className="emu-btn"
                              disabled={!!props.install?.running || item.state === 'downloading'}
                              data-tip={t('Install with sdkmanager')}
                              onClick={() => props.onInstall(item.path)}
                            >
                              <Download size={13} /> {t('Install')}
                            </button>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </section>
      </div>

      {wizardImage !== null ? (
        <Wizard
          images={wizardImages}
          busy={!!props.install?.running}
          onClose={() => setWizardImage(null)}
          onReloadImages={props.onRefreshCatalog}
          onCreate={(name, image, device) => {
            props.onCreateAvd(name, image, device);
            setWizardImage(null);
          }}
          initialImage={wizardImage}
        />
      ) : null}
    </div>
  );
}
