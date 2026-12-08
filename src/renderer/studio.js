'use strict';

document.addEventListener('DOMContentLoaded', () => {
  let activeSerial = null;
  let frameStyleIndex = 0;
  const frameStyles = ['modern', 'minimal', 'tablet', 'borderless'];

  const phoneFrame = document.getElementById('phoneFrame');
  const embeddedHost = document.getElementById('embeddedHost');
  const studioPlaceholder = document.getElementById('studioPlaceholder');

  const btnStudioHome = document.getElementById('btnStudioHome');
  const btnStudioBack = document.getElementById('btnStudioBack');
  const btnStudioPower = document.getElementById('btnStudioPower');
  const btnStudioShot = document.getElementById('btnStudioShot');
  const btnToggleFrame = document.getElementById('btnToggleFrame');

  function notifyBounds() {
    if (!embeddedHost) return;
    const rect = embeddedHost.getBoundingClientRect();
    window.api.resizeScrcpy({
      x: rect.left,
      y: rect.top,
      width: rect.width,
      height: rect.height,
    });
  }

  window.api.onStudioInit((data) => {
    activeSerial = data.serial;
    if (studioPlaceholder) {
      studioPlaceholder.innerHTML = `📱 <strong>${activeSerial || 'Dispositivo'}</strong><br><span style="font-size: 11px; opacity: 0.7;">Espelhamento em foco ativo</span>`;
    }
    setTimeout(notifyBounds, 200);
  });

  window.api.onStudioReflow(() => {
    notifyBounds();
  });

  window.addEventListener('resize', notifyBounds);

  if (btnStudioHome) {
    btnStudioHome.addEventListener('click', () => activeSerial && window.api.sendKey(activeSerial, 3));
  }
  if (btnStudioBack) {
    btnStudioBack.addEventListener('click', () => activeSerial && window.api.sendKey(activeSerial, 4));
  }
  if (btnStudioPower) {
    btnStudioPower.addEventListener('click', () => activeSerial && window.api.sendKey(activeSerial, 26));
  }
  if (btnStudioShot) {
    btnStudioShot.addEventListener('click', async () => {
      if (!activeSerial) return;
      const res = await window.api.takeScreenshot(activeSerial);
      if (res.ok) alert('Screenshot salvo em: ' + res.file);
    });
  }

  if (btnToggleFrame) {
    btnToggleFrame.addEventListener('click', () => {
      frameStyleIndex = (frameStyleIndex + 1) % frameStyles.length;
      const styleName = frameStyles[frameStyleIndex];

      if (styleName === 'modern') {
        phoneFrame.style.width = '360px';
        phoneFrame.style.height = '740px';
        phoneFrame.style.borderRadius = '44px';
        phoneFrame.style.boxShadow = '0 0 0 12px #1e293b, 0 0 0 14px #0f172a, 0 25px 60px rgba(0,0,0,0.8)';
      } else if (styleName === 'minimal') {
        phoneFrame.style.width = '360px';
        phoneFrame.style.height = '740px';
        phoneFrame.style.borderRadius = '24px';
        phoneFrame.style.boxShadow = '0 0 0 6px #334155, 0 15px 30px rgba(0,0,0,0.5)';
      } else if (styleName === 'tablet') {
        phoneFrame.style.width = '640px';
        phoneFrame.style.height = '440px';
        phoneFrame.style.borderRadius = '24px';
        phoneFrame.style.boxShadow = '0 0 0 12px #1e293b, 0 20px 40px rgba(0,0,0,0.7)';
      } else if (styleName === 'borderless') {
        phoneFrame.style.width = '100%';
        phoneFrame.style.height = '100%';
        phoneFrame.style.borderRadius = '0';
        phoneFrame.style.boxShadow = 'none';
      }
      btnToggleFrame.textContent = `📱 Moldura: ${styleName.toUpperCase()}`;
      setTimeout(notifyBounds, 100);
    });
  }
});
