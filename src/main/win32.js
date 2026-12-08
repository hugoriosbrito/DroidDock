'use strict';

// Win32 window-embedding helpers used to reparent the scrcpy mirror window
// into a DroidDock container so the phone view lives inside the app.
//
// Best-effort: if koffi or user32 is unavailable it degrades gracefully and
// callers fall back to running scrcpy in its own window.

let koffi = null;
let user32 = null;
let loadError = null;

const GWL_STYLE = -16;
const GWL_EXSTYLE = -20;

const WS_CHILD = 0x40000000;
const WS_POPUP = 0x80000000;
const WS_CAPTION = 0x00C00000;
const WS_THICKFRAME = 0x00040000;
const WS_MINIMIZEBOX = 0x00020000;
const WS_MAXIMIZEBOX = 0x00010000;
const WS_SYSMENU = 0x00080000;
const WS_VISIBLE = 0x10000000;

const WS_EX_APPWINDOW = 0x00040000;
const WS_EX_TOOLWINDOW = 0x00000080;

const SWP_NOZORDER = 0x0004;
const SWP_NOACTIVATE = 0x0010;
const SWP_FRAMECHANGED = 0x0020;
const SWP_SHOWWINDOW = 0x0040;

function init() {
  if (user32 || loadError) return;
  try {
    koffi = require('koffi');
    user32 = koffi.load('user32.dll');
    user32.FindWindowW = user32.func('__stdcall', 'FindWindowW', 'void*', ['str16', 'str16']);
    user32.SetParent = user32.func('__stdcall', 'SetParent', 'void*', ['void*', 'void*']);
    user32.GetWindowLongW = user32.func('__stdcall', 'GetWindowLongW', 'long', ['void*', 'int']);
    user32.SetWindowLongW = user32.func('__stdcall', 'SetWindowLongW', 'long', ['void*', 'int', 'long']);
    user32.MoveWindow = user32.func('__stdcall', 'MoveWindow', 'bool', ['void*', 'int', 'int', 'int', 'int', 'bool']);
    user32.SetWindowPos = user32.func('__stdcall', 'SetWindowPos', 'bool', ['void*', 'void*', 'int', 'int', 'int', 'int', 'uint']);
    user32.ShowWindow = user32.func('__stdcall', 'ShowWindow', 'bool', ['void*', 'int']);
    user32.IsWindow = user32.func('__stdcall', 'IsWindow', 'bool', ['void*']);
  } catch (err) {
    loadError = err;
    user32 = null;
  }
}

function isAvailable() {
  init();
  return !!user32;
}

function getLoadError() {
  return loadError ? String(loadError.message || loadError) : null;
}

function bufferToHandle(buf) {
  if (!buf) return null;
  if (Buffer.isBuffer(buf)) {
    const addr = buf.length >= 8 ? buf.readBigUInt64LE(0) : BigInt(buf.readUInt32LE(0));
    return koffi.as(addr, 'void*');
  }
  return buf;
}

function findWindowByTitle(title) {
  if (!isAvailable()) return null;
  const hwnd = user32.FindWindowW(null, title);
  if (hwnd && user32.IsWindow(hwnd)) return hwnd;
  return null;
}

function embed(childHwnd, parentBuffer) {
  if (!isAvailable()) throw new Error('win32 user32 not available');
  if (!childHwnd) throw new Error('child hwnd missing');
  const parent = bufferToHandle(parentBuffer);
  if (!parent) throw new Error('parent hwnd missing');

  let style = user32.GetWindowLongW(childHwnd, GWL_STYLE);
  style &= ~(WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU);
  style |= WS_CHILD | WS_VISIBLE;
  user32.SetWindowLongW(childHwnd, GWL_STYLE, style);

  let ex = user32.GetWindowLongW(childHwnd, GWL_EXSTYLE);
  ex &= ~WS_EX_APPWINDOW;
  ex |= WS_EX_TOOLWINDOW;
  user32.SetWindowLongW(childHwnd, GWL_EXSTYLE, ex);

  user32.SetParent(childHwnd, parent);
  user32.SetWindowPos(childHwnd, null, 0, 0, 0, 0,
    SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW);
  return true;
}

function resize(childHwnd, x, y, width, height) {
  if (!isAvailable() || !childHwnd) return false;
  return user32.MoveWindow(childHwnd, Math.round(x), Math.round(y), Math.round(width), Math.round(height), true);
}

function release(childHwnd) {
  if (!isAvailable() || !childHwnd) return false;
  let style = user32.GetWindowLongW(childHwnd, GWL_STYLE);
  style &= ~WS_CHILD;
  style |= WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
  user32.SetWindowLongW(childHwnd, GWL_STYLE, style);
  user32.SetParent(childHwnd, null);
  user32.SetWindowPos(childHwnd, null, 0, 0, 0, 0,
    SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW);
  return true;
}

function isWindow(childHwnd) {
  if (!isAvailable() || !childHwnd) return false;
  return !!user32.IsWindow(childHwnd);
}

module.exports = {
  isAvailable,
  getLoadError,
  findWindowByTitle,
  embed,
  resize,
  release,
  isWindow,
};
