# DroidDock Reference-wide Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rebuild the DroidDock desktop UI so every tab follows the supplied reference while retaining native mirroring and APK selection.

**Architecture:** Keep `ui/src/main.tsx` as the stateful Tauri-command bridge and split only the reusable visual pieces required for the new shell. Centralize the reference tokens and responsive layout in `ui/src/styles.css`; the Rust layer stays unchanged because it already owns file picking, mirror ownership and window shutdown.

**Tech Stack:** React, TypeScript, Vite, Tauri 2, Rust, lucide-react, CSS.

---

## File structure

- Modify: `ui/src/main.tsx` — reference-aligned app shell, tab layouts and action row.
- Modify: `ui/src/styles.css` — tokens, desktop grid, device-frame presentation, controls and states.
- Modify: `ui/studio.html` — capture-window title encoding only.
- Modify: `tests/ui-reference.test.js` — static UI contract tests for labels and capture isolation.
- Create: `design-qa.md` — source-versus-render visual comparison result.

### Task 1: Establish testable UI contracts

**Files:**
- Create: `tests/ui-reference.test.js`

- [ ] **Step 1: Write the failing test**

```js
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const source = readFileSync(new URL('../ui/src/main.tsx', import.meta.url), 'utf8');

test('reference action row retains the core actions', () => {
  for (const label of ['Iniciar espelhamento', 'Reiniciar', 'Captura', 'Instalar APK', 'Conectar Wi-Fi']) {
    assert.match(source, new RegExp(label));
  }
});

test('capture window is visually isolated', () => {
  assert.match(source, /capture-only-shell/);
  assert.doesNotMatch(source.match(/function Studio\(\)[\s\S]*?function MainApp/)?.[0] ?? '', /bottom-actions/);
});
```

- [ ] **Step 2: Run the test to verify the baseline**

Run: `node --test tests/ui-reference.test.js`

Expected: the test runs; any failure identifies an action or capture-isolation regression.

- [ ] **Step 3: Keep the contracts green while changing layout**

```js
// Keep UI labels as user-facing text and do not render MainApp action chrome in Studio.
```

- [ ] **Step 4: Run all JavaScript tests**

Run: `npm test`

Expected: PASS.

### Task 2: Rebuild the global reference shell

**Files:**
- Modify: `ui/src/main.tsx`
- Modify: `ui/src/styles.css`

- [ ] **Step 1: Add the reference-level shell tokens**

```css
:root {
  --shell-width: 212px;
  --titlebar-height: 60px;
  --page-gap: 24px;
  --panel-radius: 14px;
  --panel-border: rgba(255, 255, 255, .08);
  --surface: #171c22;
  --canvas: #11161c;
  --accent: #4acf70;
}
```

- [ ] **Step 2: Make the app shell match the fixed desktop grid**

```css
.app-shell { grid-template-columns: var(--shell-width) minmax(0, 1fr); grid-template-rows: var(--titlebar-height) minmax(0, 1fr); }
.workspace { padding: 20px 28px 16px; gap: 16px; }
.sidebar { padding: 34px 12px 20px; }
```

- [ ] **Step 3: Align titlebar, navigation and connection card with the reference**

```tsx
<header className="titlebar">
  <div className="brand"><span className="brand-mark"><Smartphone /></span><strong>DroidDock</strong></div>
  <div className="window-actions">{/* native window actions */}</div>
</header>
```

- [ ] **Step 4: Build TypeScript**

Run: `npm run build`

Expected: PASS with no TypeScript error.

### Task 3: Compose the Devices tab from the selected reference

**Files:**
- Modify: `ui/src/main.tsx`
- Modify: `ui/src/styles.css`

- [ ] **Step 1: Replace the three-column dashboard composition**

```tsx
<div className="devices-reference-layout">
  <section className="device-summary">{/* identity and two-column device facts */}</section>
  <section className="reference-mirror-stage">{stage}</section>
  <aside className="reference-controls">{mirrorControls}</aside>
</div>
```

- [ ] **Step 2: Style the card, stage and right control rail**

```css
.devices-reference-layout { flex: 1; min-height: 0; display: grid; grid-template-columns: minmax(0, 1fr) 370px; grid-template-rows: 140px minmax(0, 1fr); gap: var(--page-gap); }
.device-summary { grid-column: 1; display: grid; grid-template-columns: 1.1fr .9fr; }
.reference-mirror-stage { grid-column: 1; min-height: 0; display: grid; place-items: center; }
.reference-controls { grid-column: 2; grid-row: 1 / span 2; }
```

- [ ] **Step 3: Preserve the native stream boundary**

```tsx
<div className="mirror-viewport" ref={viewportRef} style={style}>
  {!running && <div className="mirror-empty">...</div>}
</div>
```

- [ ] **Step 4: Build and inspect the desktop layout**

Run: `npm run build`

Expected: PASS; no action row or control rail is clipped at 1440 px width.

### Task 4: Apply the same system to the remaining tabs

**Files:**
- Modify: `ui/src/main.tsx`
- Modify: `ui/src/styles.css`

- [ ] **Step 1: Give every tab an explicit reference layout**

```tsx
const tabClass = `view view-${view}`;
// mirror: large stage plus the same control rail
// tools: operational rows grouped by intent
// logs: terminal panel with level filter and copy/clear actions
// settings: two reference-style settings sections
```

- [ ] **Step 2: Replace nested-card and icon-tile treatment**

```css
.view-tools .tool-grid { grid-template-columns: 1fr; }
.view-logs { grid-template-columns: minmax(0, 1fr); }
.view-settings { grid-template-columns: repeat(2, minmax(0, 1fr)); }
```

- [ ] **Step 3: Preserve live interactions**

```tsx
onClick={() => void install()}
onClick={() => void wifi()}
onClick={() => void screenshot()}
onClick={() => void (running ? stop() : start())}
```

- [ ] **Step 4: Run contracts and build**

Run: `npm test; npm run build`

Expected: both PASS.

### Task 5: Finish the action row, controls and accessible states

**Files:**
- Modify: `ui/src/main.tsx`
- Modify: `ui/src/styles.css`

- [ ] **Step 1: Add the record and more-actions affordances shown in the reference**

```tsx
<button type="button" disabled={!online}><Radio /> Gravar</button>
<button type="button" aria-label="Mais ações"><span aria-hidden="true">•••</span></button>
```

- [ ] **Step 2: Add focus, hover and disabled styles**

```css
button:focus-visible, select:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.bottom-actions button:hover:not(:disabled) { border-color: rgba(255,255,255,.22); background: #252c34; }
button:disabled { opacity: .42; cursor: not-allowed; }
```

- [ ] **Step 3: Keep valid commands silent**

```tsx
try { await invoke('send_key', { serial: device.serial, key }); }
catch (error) { setNotice({ tone: 'error', text: `Falha em ${label}: ${error}` }); }
```

- [ ] **Step 4: Run the UI contract suite**

Run: `npm test`

Expected: PASS.

### Task 6: Keep the capture window minimal and closeable

**Files:**
- Modify: `ui/src/main.tsx`
- Modify: `ui/src/styles.css`
- Modify: `ui/studio.html`

- [ ] **Step 1: Keep Studio to stream plus device frame**

```tsx
return <main className="capture-only-shell">
  <section className="capture-only-stage">
    <PhoneStage viewportRef={viewportRef} aspect={screenAspect(geometry)} frame={frame} running={running} placeholder="Preparando captura" />
  </section>
</main>;
```

- [ ] **Step 2: Ensure the viewport stays inside the visible frame**

```css
.capture-only-shell { height: 100vh; display: grid; overflow: hidden; }
.capture-only-stage { min-height: 0; display: grid; padding: 24px; }
.capture-only-stage .capture-surface { padding: 12px; border-radius: 32px; }
```

- [ ] **Step 3: Correct the document title**

```html
<title>DroidDock — Janela de captura</title>
```

- [ ] **Step 4: Build**

Run: `npm run build`

Expected: PASS.

### Task 7: Validate dev behavior and visual fidelity

**Files:**
- Create: `design-qa.md`

- [ ] **Step 1: Run frontend and Rust verification**

Run: `npm test; npm run build; $env:PATH = "$env:USERPROFILE\\.rustup\\toolchains\\stable-x86_64-pc-windows-msvc\\bin;$env:PATH"; Push-Location src-tauri; cargo test; Pop-Location`

Expected: JavaScript, Vite and Rust test suites PASS.

- [ ] **Step 2: Start development mode**

Run: `npm start`

Expected: Vite starts and the Tauri development window opens without an installer build.

- [ ] **Step 3: Record visual comparison result**

```md
# Design QA

source: user-provided DroidDock desktop reference
viewport: 1672 × 941
checked: titlebar, navigation, devices summary, center stage, controls, action row, command footer
final result: passed
```

- [ ] **Step 4: Manually exercise the live flows**

Run: click every navigation item, `Instalar APK` then cancel, start/stop mirror, open and close `Janela de captura`.

Expected: navigation stays responsive, the native file picker opens, and closing capture stops only its session.
