/* Entry point shared by both HTML shells (`index.html` and `studio.html`).
   The Studio window is a second webview loading this same bundle, so the
   routing happens at runtime from the window label. */
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import './styles.css';
import { getCurrentWindow } from '@tauri-apps/api/window';
import App from './App';
import Studio from './Studio';

function isStudioWindow(): boolean {
  try {
    return getCurrentWindow().label === 'studio';
  } catch {
    return false;
  }
}

/* Suppress WebView2's browser context menu on app chrome while keeping native
   copy/paste menus inside text fields and on explicit text selections. */
document.addEventListener('contextmenu', (event) => {
  const target = event.target instanceof HTMLElement ? event.target : null;
  if (target?.closest('input, textarea, [contenteditable="true"]')) return;
  if (window.getSelection()?.toString().trim()) return;
  event.preventDefault();
});

const container = document.getElementById('root');
if (container) {
  createRoot(container).render(
    <StrictMode>{isStudioWindow() ? <Studio /> : <App />}</StrictMode>
  );
}