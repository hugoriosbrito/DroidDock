/* Minimal i18n: the canonical English string is the key, `pt.ts` maps it to
   Portuguese, and `t()` interpolates `{name}` params into the result. A
   module-level locale store (not a React provider) lets non-component code -
   option lists in lib/mirror.ts, error text in lib/api.ts - translate the same
   way; `useT()` just subscribes the calling component for re-render. */

import { useSyncExternalStore } from 'react';
import { PT } from './i18n/pt';

export type Locale = 'en' | 'pt';

const STORAGE_KEY = 'droiddock.locale';

const dictionaries: Record<Locale, Record<string, string>> = { en: {}, pt: PT };

function detect(): Locale {
  try {
    const stored = localStorage.getItem(STORAGE_KEY);
    if (stored === 'en' || stored === 'pt') return stored;
    if (navigator.language?.toLowerCase().startsWith('pt')) return 'pt';
  } catch { /* storage/navigator unavailable */ }
  return 'en';
}

function syncDocumentLang(locale: Locale): void {
  try {
    if (typeof document !== 'undefined' && document.documentElement) {
      document.documentElement.lang = locale === 'pt' ? 'pt-BR' : 'en';
    }
  } catch { /* document unavailable */ }
}

let current: Locale = detect();
syncDocumentLang(current);
const listeners = new Set<() => void>();

function subscribe(callback: () => void): () => void {
  listeners.add(callback);
  return () => { listeners.delete(callback); };
}

export function setLocale(locale: Locale): void {
  syncDocumentLang(locale);
  if (locale === current) return;
  current = locale;
  try { localStorage.setItem(STORAGE_KEY, locale); } catch { /* private mode */ }
  listeners.forEach((callback) => callback());
}

export function getLocale(): Locale {
  return current;
}

/** BCP-47 tag for Intl/toLocale* calls that must follow the app locale. */
export function localeTag(): string {
  return current === 'pt' ? 'pt-BR' : 'en-US';
}

export function t(key: string, params?: Record<string, string | number>): string {
  let text = dictionaries[current][key] ?? key;
  if (params) {
    for (const [name, value] of Object.entries(params)) {
      text = text.replaceAll(`{${name}}`, String(value));
    }
  }
  return text;
}

/** Subscribes the component to locale changes and returns `t`. Every
    component that renders translated text must call this once. */
export function useT(): typeof t {
  useSyncExternalStore(subscribe, getLocale);
  return t;
}

/** Locale + setter for the language switcher. */
export function useLocale(): [Locale, (locale: Locale) => void] {
  const locale = useSyncExternalStore(subscribe, getLocale);
  return [locale, setLocale];
}
