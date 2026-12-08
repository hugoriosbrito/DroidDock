# DroidDock Capture and View Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the live Android view native-quality, visually framed, resizable, and reliably capturable while separating device tools from preview controls.

**Architecture:** The Rust backend owns native scrcpy window geometry, rounded clipping, session ownership, file picking, and close behavior. The React UI owns view modes, frame composition, controls, and tool grouping. The testable Rust helpers isolate platform-independent selection and geometry policy.

**Tech Stack:** Tauri 2, Rust, Windows Win32 APIs, React 19, TypeScript, Vite, scrcpy 4.1.

---

### Task 1: Native-quality and rounded embedded video

**Files:**
- Modify: `src-tauri/src/lib.rs`
- Modify: `ui/src/main.tsx`
- Test: `src-tauri/src/lib.rs`

- [ ] **Step 1: Write failing Rust tests for native video defaults and rounded regions**

```rust
#[test]
fn native_preset_does_not_cap_video_size() {
    assert_eq!(MirrorOptions::default().max_size, 0);
}

#[test]
fn rounded_region_matches_the_video_bounds() {
    assert_eq!(rounded_region_radius(360, 720), 28);
}
```

- [ ] **Step 2: Run the tests and verify they fail**

Run: `cargo test native_preset_does_not_cap_video_size rounded_region_matches_the_video_bounds`

Expected: a default of `1920` and missing `rounded_region_radius`.

- [ ] **Step 3: Implement the minimal backend policy**

```rust
impl Default for MirrorOptions {
    fn default() -> Self { Self { max_size: 0, /* existing fields */ } }
}

fn rounded_region_radius(width: i32, height: i32) -> i32 {
    (width.min(height) / 13).clamp(18, 32)
}
```

Apply the radius with `CreateRoundRectRgn` and `SetWindowRgn` in the Win32 resize path after `SetWindowPos`, and clear the region when the frame mode is disabled.

- [ ] **Step 4: Make the frontend send the selected frame clipping mode**

```ts
type Bounds = { x: number; y: number; width: number; height: number; visible: boolean; rounded: boolean };
```

Set `rounded: frame` in `readBounds`, retain the display cutout bounds, and use `maxSize: 0` in the native preset.

- [ ] **Step 5: Verify the task**

Run: `cargo test` and `npm run build`.

Expected: tests pass; the live 1080x2400 device is no longer scaled down to 864x1920.

### Task 2: Frame composition and view modes

**Files:**
- Modify: `ui/src/main.tsx`
- Modify: `ui/src/styles.css`

- [ ] **Step 1: Write a failing pure TypeScript view-mode test or extract a testable helper**

```ts
export function frameEnabled(mode: ViewMode) {
  return mode === 'frame';
}
```

Test that `frameEnabled('bare')` and `frameEnabled('fullscreen')` are false.

- [ ] **Step 2: Run the helper test and verify it fails because `ViewMode` is absent**

Run: `node --test tests/view-mode.test.js`

Expected: missing module/export failure.

- [ ] **Step 3: Implement the four modes**

```ts
type ViewMode = 'frame' | 'bare' | 'fullscreen' | 'landscape';
const VIEW_MODES = [
  { id: 'frame', label: 'Moldura' },
  { id: 'bare', label: 'Sem moldura' },
  { id: 'fullscreen', label: 'Tela cheia' },
  { id: 'landscape', label: 'Paisagem' },
] as const;
```

Render mode buttons in Ferramentas and Espelhamento, call `windowAction('toggle-fullscreen')` only for fullscreen, rotate the fitted container for landscape, and remove every `.session-state` render from the device preview.

- [ ] **Step 4: Make the CSS preserve the bezel**

```css
.phone-frame { overflow: hidden; border-radius: 30px; }
.phone-frame .mirror-viewport { border-radius: 21px; }
.mirror-column .session-state { display: none; }
```

The native region from Task 1 supplies the actual clipping; these rules retain the visual bezel and empty-state shape.

- [ ] **Step 5: Verify in dev**

Run: `npm start`.

Expected: all four modes work; Devices shows no text below the phone; the video stays inside rounded screen corners.

### Task 3: Tools page and native APK selector

**Files:**
- Modify: `src-tauri/Cargo.toml`
- Modify: `src-tauri/src/lib.rs`
- Modify: `ui/src/main.tsx`
- Test: `src-tauri/src/lib.rs`

- [ ] **Step 1: Write failing APK path validation tests**

```rust
#[test]
fn accepts_an_apk_path() { assert!(is_apk_path("C:\\Downloads\\app.apk")); }
#[test]
fn rejects_a_non_apk_path() { assert!(!is_apk_path("C:\\Downloads\\app.zip")); }
```

- [ ] **Step 2: Run and verify failure**

Run: `cargo test accepts_an_apk_path rejects_a_non_apk_path`

Expected: `is_apk_path` is undefined.

- [ ] **Step 3: Add a native file-picker command and validation**

```rust
fn is_apk_path(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("apk"))
}

#[tauri::command]
fn pick_apk() -> Result<Option<String>, String> { /* Windows file dialog filtered to *.apk */ }
```

The dialog returns `None` for cancellation and `install_apk` rejects non-APK paths before executing ADB.

- [ ] **Step 4: Replace prompt-based installation in React**

```ts
const path = await invoke<string | null>('pick_apk');
if (!path) return;
await invoke('install_apk', { serial: device.serial, path });
```

Move preview-specific controls out of Dispositivos and make Ferramentas the home for capture, APK, Wi-Fi, command copy and the four view modes.

- [ ] **Step 5: Verify the task**

Run: `cargo test` and select an APK through the UI without installing it.

Expected: cancel is silent; a chosen `.apk` path is shown before ADB installation begins.

### Task 4: Janela de captura lifecycle

**Files:**
- Modify: `src-tauri/src/lib.rs`
- Modify: `ui/src/main.tsx`
- Modify: `ui/src/styles.css`
- Test: `src-tauri/src/lib.rs`

- [ ] **Step 1: Write a failing test for the capture-window label**

```rust
#[test]
fn capture_window_title_is_not_obs_frame() {
    assert_eq!(capture_window_title(), "DroidDock - Janela de captura");
}
```

- [ ] **Step 2: Run and verify failure**

Run: `cargo test capture_window_title_is_not_obs_frame`

Expected: missing function.

- [ ] **Step 3: Implement the capture window contract**

```rust
fn capture_window_title() -> &'static str { "DroidDock - Janela de captura" }
```

Create the Studio window with this title and `WebviewUrl::App("studio.html".into())`; in development, use the configured Tauri dev URL only when Vite is confirmed available. In `CloseRequested`, call `stop_session_for("studio", ...)`, destroy the capture window, and never call `quit_app`.

- [ ] **Step 4: Simplify the capture UI**

Replace `DroidDock Studio <em>Frame OBS</em>` with `Janela de captura`; remove the footer status copy; keep explicit Stop, frame toggle, minimize, maximize, fullscreen and close controls. Escape stops the session and the native close button destroys only the capture window.

- [ ] **Step 5: Verify in the running dev app**

Run: `npm start`, open Janela de captura, start the mirror, press Escape, reopen it, and close it using its X.

Expected: no black screen, no `127.0.0.1` error, and the main DroidDock window remains open after capture-window close.
