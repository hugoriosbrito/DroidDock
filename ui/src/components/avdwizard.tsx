/* "Create virtual device": the AVD wizard. Three steps in one native Top-Layer
   `<dialog>` modal (`ModalSurface`): Profile (`avdmanager list device` / SDK XML)
   -> System image (`system-images/*`) -> Configure (name + summary). */

import { Fragment, useEffect, useId, useMemo, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import {
  Car, ChevronLeft, ChevronRight, CircleAlert, Layers, LoaderCircle, Monitor,
  Smartphone, Tablet, TabletSmartphone, Tv, Watch, X
} from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import { ModalSurface } from './dialog';
import { SearchField } from './kit';
import { api } from '../lib/api';
import type { DeviceProfile } from '../lib/types';
import { imageName } from '../views/catalog';
import { t, useT } from '../lib/i18n';

export type AvdWizardProps = {
  /** Visibility flag for callers that keep the wizard mounted (Catalog);
      conditional-mount callers (Devices) simply omit it. */
  open?: boolean;
  /** Installed system image package ids (`system-images;android-35;...`). */
  images: string[];
  /** Busy label (App.tsx's guard text) or plain flag; disables Create. */
  busy: boolean | string;
  onCreate: (name: string, image: string, device?: string) => void;
  onClose: () => void;
  /** Preselected image on open, from Catalog's per-row "AVD" entry point. */
  initialImage?: string;
  /** Lets the empty-images state deep-link into the Catalog page. */
  onBrowseCatalog?: () => void;
  /** Re-reads `list_system_images` from the empty-images state. */
  onReloadImages?: () => void;
};

/** The categories Rust's `profile_category` emits for device profiles. */
const CATEGORIES: { name: string; icon: LucideIcon }[] = [
  { name: 'Phone', icon: Smartphone },
  { name: 'Foldable', icon: TabletSmartphone },
  { name: 'Tablet', icon: Tablet },
  { name: 'Watch', icon: Watch },
  { name: 'TV', icon: Tv },
  { name: 'Automotive', icon: Car },
  { name: 'Desktop', icon: Monitor }
];

/** Row icon for a device/AVD whose profile category is known. */
export function categoryIcon(category: string): LucideIcon {
  return CATEGORIES.find((cat) => cat.name === category)?.icon ?? Smartphone;
}

const STEPS = ['Profile', 'System image', 'Configure'] as const;
const HINTS = [
  'Select a device profile',
  'Select a system image',
  'Name the AVD, no spaces'
] as const;

const GENERIC = '__generic__';

type ProfilesState = 'loading' | 'ready' | 'error';

function nameIssue(value: string): string {
  const trimmed = value.trim();
  if (!trimmed) return t('Name is required.');
  if (/\s/.test(trimmed)) return t('No spaces, use _ or -.');
  if (!/^[A-Za-z0-9._-]+$/.test(trimmed)) return t('Use only letters, numbers, dot, _ and -.');
  return '';
}

function suggestName(profile: DeviceProfile | null): string {
  if (!profile?.name) return '';
  return profile.name.replace(/[^A-Za-z0-9._-]+/g, '_').replace(/^_+|_+$/g, '');
}

export function AvdWizard(props: AvdWizardProps) {
  const t = useT();
  const open = props.open !== false;
  const isBusy = !!props.busy;
  const [step, setStep] = useState(0);
  const [profiles, setProfiles] = useState<DeviceProfile[]>([]);
  const [profilesState, setProfilesState] = useState<ProfilesState>('loading');
  const [profilesError, setProfilesError] = useState('');
  const [category, setCategory] = useState('Phone');
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<string | null>(null);
  const [image, setImage] = useState('');
  const [name, setName] = useState('');
  const [nameTouched, setNameTouched] = useState(false);

  const searchRef = useRef<HTMLInputElement | null>(null);
  const nameRef = useRef<HTMLInputElement | null>(null);
  const titleId = useId();

  const loadProfiles = async () => {
    setProfilesState('loading');
    setProfilesError('');
    try {
      setProfiles(await api.listDeviceProfiles());
      setProfilesState('ready');
    } catch (issue) {
      setProfiles([]);
      setProfilesError(String(issue));
      setProfilesState('error');
    }
  };

  useEffect(() => {
    if (!open) return;
    setStep(0);
    setCategory('Phone');
    setQuery('');
    setSelected(null);
    setImage(props.initialImage ?? props.images[0] ?? '');
    setName('');
    setNameTouched(false);
    void loadProfiles();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  /* Per-step autofocus: the profile search on step 1, the name field on step 3. */
  useEffect(() => {
    if (!open) return;
    const raf = window.requestAnimationFrame(() => {
      if (step === 0) searchRef.current?.focus();
      else if (step === 2) nameRef.current?.focus();
    });
    return () => window.cancelAnimationFrame(raf);
  }, [open, step]);

  const countByCategory = useMemo(() => {
    const map = new Map<string, number>();
    for (const profile of profiles) {
      map.set(profile.category, (map.get(profile.category) ?? 0) + 1);
    }
    return map;
  }, [profiles]);

  const needle = query.trim().toLowerCase();
  const filtered = profiles.filter(
    (profile) =>
      profile.category === category &&
      (!needle || `${profile.name} ${profile.id} ${profile.oem}`.toLowerCase().includes(needle))
  );
  const genericVisible = !needle || 'generic sem perfil default'.includes(needle);

  const selectedProfile =
    selected && selected !== GENERIC ? profiles.find((profile) => profile.id === selected) ?? null : null;
  const issue = nameIssue(name);
  const canNext = step === 0 ? selected !== null : step === 1 ? image !== '' : false;

  const goNext = () => {
    if (!canNext) return;
    if (step === 1 && !name) setName(suggestName(selectedProfile));
    setStep(step + 1);
  };

  const create = () => {
    if (issue || isBusy) return;
    props.onCreate(name.trim(), image, selectedProfile ? selectedProfile.id : undefined);
    props.onClose();
  };

  const railSample = (cat: string): string => {
    const names = profiles
      .filter((profile) => profile.category === cat)
      .slice(0, 2)
      .map((profile) => profile.name);
    const extra = (countByCategory.get(cat) ?? 0) > 2 ? ', …' : '';
    return names.length ? names.join(', ') + extra : '';
  };

  let body: ReactNode;
  if (step === 0) {
    body = (
      <>
        <nav className="avdw-rail" aria-label={t('Profile categories')}>
          {CATEGORIES.map((cat) => {
            const Icon = cat.icon;
            const sample = railSample(cat.name);
            return (
              <button
                key={cat.name}
                type="button"
                className={category === cat.name ? 'avdw-cat on' : 'avdw-cat'}
                aria-pressed={category === cat.name}
                onClick={() => setCategory(cat.name)}
              >
                <Icon size={13} />
                <span className="avdw-cat-name">
                  {t(cat.name)}
                  {sample ? <small>{sample}</small> : null}
                </span>
                <span className="avdw-cat-n">{countByCategory.get(cat.name) ?? 0}</span>
              </button>
            );
          })}
        </nav>
        <div className="avdw-main">
          <div className="avdw-find">
            <SearchField
              inputRef={searchRef}
              value={query}
              onValue={setQuery}
              placeholder={t('Search profiles…')}
              ariaLabel={t('Search profiles')}
              clearLabel={t('Clear search')}
              className="avdw-search"
            />
          </div>
          {profilesState === 'error' ? (
            <p className="avdw-err" role="alert">
              <CircleAlert size={13} /> {profilesError}
              <button type="button" className="emu-btn ghost" onClick={() => void loadProfiles()}>
                {t('Retry')}
              </button>
            </p>
          ) : null}
          {profilesState === 'loading' ? (
            <div className="avdw-empty">
              <LoaderCircle size={16} className="spin" />
              {t('Loading device profiles…')}
            </div>
          ) : (
            <div className="avdw-grid">
              {genericVisible ? (
                <button
                  type="button"
                  className={selected === GENERIC ? 'avdw-card generic on' : 'avdw-card generic'}
                  onClick={() => setSelected(GENERIC)}
                >
                  <b>{t('No profile (generic)')}</b>
                  <small>{t('avdmanager default, no -d flag')}</small>
                </button>
              ) : null}
              {filtered.map((profile) => (
                <button
                  key={profile.id}
                  type="button"
                  className={selected === profile.id ? 'avdw-card on' : 'avdw-card'}
                  onClick={() => setSelected(profile.id)}
                >
                  <b>{profile.name || profile.id}</b>
                  <small>{profile.oem || '-'}</small>
                  <small className="mono">{profile.id}</small>
                </button>
              ))}
              {filtered.length === 0 && profilesState === 'ready' ? (
                <div className="avdw-empty" style={{ gridColumn: '1 / -1' }}>
                  {profiles.length === 0
                    ? t('No profiles returned by avdmanager.')
                    : t('No profiles in this category match the search.')}
                </div>
              ) : null}
            </div>
          )}
        </div>
      </>
    );
  } else if (step === 1) {
    body = (
      <div className="avdw-main">
        {props.images.length === 0 ? (
          <div className="avdw-empty">
            <Layers size={16} />
            <span>{t('No system images installed. Install one in Catalog.')}</span>
            <span style={{ display: 'flex', gap: 8 }}>
              {props.onReloadImages ? (
                <button type="button" className="emu-btn ghost" onClick={props.onReloadImages}>
                  {t('Reload')}
                </button>
              ) : null}
              {props.onBrowseCatalog ? (
                <button type="button" className="emu-btn" onClick={props.onBrowseCatalog}>
                  <Layers size={13} /> {t('Browse catalog')}
                </button>
              ) : null}
            </span>
          </div>
        ) : (
          <div className="avdw-list" role="listbox" aria-label={t('System images')}>
            {props.images.map((item) => (
              <button
                key={item}
                type="button"
                role="option"
                aria-selected={image === item}
                className={image === item ? 'avdw-img on' : 'avdw-img'}
                onClick={() => setImage(item)}
              >
                <b>{imageName(item)}</b>
                <span className="mono">{item}</span>
              </button>
            ))}
          </div>
        )}
      </div>
    );
  } else {
    body = (
      <div className="avdw-main">
        <div className="avdw-cfg">
          <label className="field">
            <span>{t('Name')}</span>
            <input
              ref={nameRef}
              type="text"
              className={issue && (nameTouched || name) ? 'invalid' : undefined}
              value={name}
              placeholder="Pixel_6"
              onChange={(event) => {
                setName(event.target.value);
                setNameTouched(true);
              }}
              onKeyDown={(event) => {
                if (event.key === 'Enter') {
                  event.preventDefault();
                  create();
                }
              }}
            />
          </label>
          {issue && nameTouched && name ? (
            <p className="avdw-name-err">{issue}</p>
          ) : (
            <p className="avdw-name-hint">{t('Letters, numbers, dot, _ and -, no spaces.')}</p>
          )}
          <dl className="avdw-sum">
            <div>
              <dt>{t('Profile')}</dt>
              <dd>
                {selectedProfile ? selectedProfile.name || selectedProfile.id : t('No profile (generic)')}
                {selectedProfile ? <span className="mono">{selectedProfile.id}</span> : null}
              </dd>
            </div>
            <div>
              <dt>{t('System image')}</dt>
              <dd>
                {imageName(image)}
                <span className="mono">{image}</span>
              </dd>
            </div>
          </dl>
        </div>
      </div>
    );
  }

  return (
    <ModalSurface open={open} onClose={props.onClose} ariaLabelledBy={titleId} className="avdw">
      <header className="avdw-head">
        <div>
          <h2 id={titleId}>{t('Create virtual device')}</h2>
          <p className="avdw-sub">{t('Saved to ~/.android/avd')}</p>
        </div>
        <div className="avdw-steps" aria-hidden="true">
          {STEPS.map((label, index) => (
            <Fragment key={label}>
              {index > 0 ? <span className="avdw-sep" aria-hidden="true" /> : null}
              <span className={index === step ? 'avdw-step on' : index < step ? 'avdw-step done' : 'avdw-step'}>
                <b>{index + 1}</b> {t(label)}
              </span>
            </Fragment>
          ))}
        </div>
        <button
          type="button"
          className="avdw-close"
          aria-label={t('Close')}
          data-tip={t('Close (Esc)')}
          onClick={props.onClose}
        >
          <X size={15} />
        </button>
      </header>

      <div className="avdw-body">{body}</div>

      <footer className="avdw-foot">
        <span className="avdw-hint">{t(HINTS[step])}</span>
        {step > 0 ? (
          <button type="button" className="emu-btn ghost" onClick={() => setStep(step - 1)}>
            <ChevronLeft size={13} /> {t('Back')}
          </button>
        ) : null}
        <button type="button" className="emu-btn" onClick={props.onClose}>
          {t('Cancel')}
        </button>
        {step < STEPS.length - 1 ? (
          <button type="button" className="emu-btn primary" disabled={!canNext} onClick={goNext}>
            {t('Next')} <ChevronRight size={13} />
          </button>
        ) : (
          <button type="button" className="emu-btn primary" disabled={!!issue || isBusy} onClick={create}>
            {t('Create')}
          </button>
        )}
      </footer>
    </ModalSurface>
  );
}
