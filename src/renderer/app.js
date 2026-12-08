'use strict';

document.addEventListener('DOMContentLoaded', async () => {
  let activeDevice = null;
  let allDevices = [];
  let isRecording = false;
  let isLogcatRunning = false;
  let currentSettings = {};

  const navItems = document.querySelectorAll('.nav-item');
  const tabViews = document.querySelectorAll('.tab-view');

  const adbDot = document.getElementById('adbDot');
  const adbStatusText = document.getElementById('adbStatusText');
  const btnRestartAdb = document.getElementById('btnRestartAdb');
  const deviceCountLabel = document.getElementById('deviceCountLabel');

  const devModel = document.getElementById('devModel');
  const devStatus = document.getElementById('devStatus');
  const devAndroid = document.getElementById('devAndroid');
  const devRes = document.getElementById('devRes');
  const devBattery = document.getElementById('devBattery');
  const devSerial = document.getElementById('devSerial');

  const ctrlPreset = document.getElementById('ctrlPreset');
  const ctrlRes = document.getElementById('ctrlRes');
  const ctrlFps = document.getElementById('ctrlFps');
  const ctrlBitrate = document.getElementById('ctrlBitrate');
  const ctrlAudio = document.getElementById('ctrlAudio');
  const ctrlStayAwake = document.getElementById('ctrlStayAwake');
  const ctrlShowTouches = document.getElementById('ctrlShowTouches');

  const btnStartMirror = document.getElementById('btnStartMirror');
  const btnStopMirror = document.getElementById('btnStopMirror');
  const btnOpenStudio = document.getElementById('btnOpenStudio');
  const btnScreenshot = document.getElementById('btnScreenshot');
  const btnRecordToggle = document.getElementById('btnRecordToggle');
  const btnInstallApk = document.getElementById('btnInstallApk');
  const btnConnectWifi = document.getElementById('btnConnectWifi');
  const btnOpenFolder = document.getElementById('btnOpenFolder');
  const cmdPreviewText = document.getElementById('cmdPreviewText');
  const btnCopyCmd = document.getElementById('btnCopyCmd');

  const devicesListContainer = document.getElementById('devicesListContainer');
  const logTerminal = document.getElementById('logTerminal');
  const btnToggleLogcat = document.getElementById('btnToggleLogcat');
  const btnClearLogs = document.getElementById('btnClearLogs');

  const embeddedHostMain = document.getElementById('embeddedHostMain');
  const placeholderMain = document.getElementById('placeholderMain');

  function notifyBoundsMain() {
    if (!embeddedHostMain) return;
    const rect = embeddedHostMain.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      window.api.resizeScrcpy({
        x: rect.left,
        y: rect.top,
        width: rect.width,
        height: rect.height,
      });
    }
  }

  window.addEventListener('resize', notifyBoundsMain);

  navItems.forEach((item) => {
    item.addEventListener('click', () => {
      const targetTab = item.getAttribute('data-tab');
      navItems.forEach((n) => n.classList.remove('active'));
      tabViews.forEach((v) => v.classList.remove('active'));

      item.classList.add('active');
      const view = document.getElementById(`view-${targetTab}`);
      if (view) view.classList.add('active');
      setTimeout(notifyBoundsMain, 50);
    });
  });

  function appendLog(source, msg) {
    const timeStr = new Date().toLocaleTimeString();
    const line = `[${timeStr}] [${source}] ${msg}\n`;
    if (logTerminal) {
      logTerminal.textContent += line;
      logTerminal.scrollTop = logTerminal.scrollHeight;
    }
  }

  try {
    currentSettings = await window.api.getSettings();
  } catch (err) {
    appendLog('System', 'Erro ao carregar configuracoes: ' + err.message);
  }

  function updateCommandPreview() {
    if (!activeDevice) {
      if (cmdPreviewText) cmdPreviewText.textContent = '> scrcpy [selecione um dispositivo]';
      return;
    }
    const parts = ['scrcpy', '-s', activeDevice.serial];
    const resVal = ctrlRes ? ctrlRes.value : '1080';
    if (resVal !== '0') parts.push('-m', resVal);
    if (ctrlBitrate) parts.push('-b', ctrlBitrate.value);
    if (ctrlFps) parts.push('--max-fps', ctrlFps.value);
    if (ctrlAudio && !ctrlAudio.checked) parts.push('--no-audio');
    if (ctrlStayAwake && ctrlStayAwake.checked) parts.push('-w');
    if (ctrlShowTouches && ctrlShowTouches.checked) parts.push('-t');

    if (cmdPreviewText) cmdPreviewText.textContent = '> ' + parts.join(' ');
  }

  [ctrlPreset, ctrlRes, ctrlFps, ctrlBitrate, ctrlAudio, ctrlStayAwake, ctrlShowTouches].forEach((el) => {
    if (el) el.addEventListener('change', updateCommandPreview);
  });

  if (btnCopyCmd) {
    btnCopyCmd.addEventListener('click', () => {
      navigator.clipboard.writeText(cmdPreviewText.textContent.replace(/^>\s*/, ''));
      btnCopyCmd.textContent = '✓ Copiado!';
      setTimeout(() => { btnCopyCmd.textContent = '📋 Copiar'; }, 2000);
    });
  }

  async function refreshDevices() {
    try {
      const res = await window.api.listDevices();
      if (!res.ok) {
        if (adbDot) adbDot.className = 'status-dot';
        if (adbStatusText) adbStatusText.textContent = 'ADB Inativo';
        if (deviceCountLabel) deviceCountLabel.textContent = 'ADB com erro: ' + res.error;
        return;
      }

      if (adbDot) adbDot.className = 'status-dot online';
      if (adbStatusText) adbStatusText.textContent = 'Servidor ADB OK';

      allDevices = res.devices || [];
      if (allDevices.length === 0) {
        if (deviceCountLabel) deviceCountLabel.textContent = 'Nenhum dispositivo encontrado';
        if (devModel) devModel.textContent = 'Nenhum';
        if (devStatus) devStatus.textContent = 'Desconectado';
        if (devAndroid) devAndroid.textContent = '-';
        if (devRes) devRes.textContent = '-';
        if (devBattery) devBattery.textContent = '-';
        if (devSerial) devSerial.textContent = '-';
        activeDevice = null;
        updateCommandPreview();
        renderDevicesList();
        return;
      }

      if (deviceCountLabel) deviceCountLabel.textContent = `${allDevices.length} dispositivo(s) conectado(s)`;
      if (!activeDevice) activeDevice = allDevices[0];

      if (devModel) devModel.textContent = activeDevice.model || activeDevice.serial;
      if (devStatus) devStatus.textContent = activeDevice.state === 'device' ? '✓ Conectado (' + activeDevice.transport + ')' : activeDevice.state;
      if (devAndroid) devAndroid.textContent = activeDevice.androidVersion ? `Android ${activeDevice.androidVersion} (SDK ${activeDevice.sdk})` : '-';
      if (devRes) devRes.textContent = activeDevice.resolution ? `${activeDevice.resolution.width} × ${activeDevice.resolution.height}` : '-';
      if (devBattery) devBattery.textContent = activeDevice.battery && activeDevice.battery.level ? `${activeDevice.battery.level}%` : '-';
      if (devSerial) devSerial.textContent = activeDevice.serial;

      updateCommandPreview();
      renderDevicesList();
    } catch (err) {
      appendLog('ADB', 'Erro ao listar dispositivos: ' + err.message);
    }
  }

  function renderDevicesList() {
    if (!devicesListContainer) return;
    if (allDevices.length === 0) {
      devicesListContainer.innerHTML = '<p style="color: var(--text-muted);">Nenhum dispositivo Android detectado via USB ou Wi-Fi.</p>';
      return;
    }

    devicesListContainer.innerHTML = allDevices.map((d) => `
      <div class="card" style="padding: 12px; display: flex; flex-direction: row; align-items: center; justify-content: space-between;">
        <div>
          <strong style="color: var(--text-main); font-size: 15px;">${d.model || d.serial}</strong>
          <div style="font-size: 12px; color: var(--text-muted); margin-top: 4px;">
            Serial: ${d.serial} | Transport: ${d.transport} | Android ${d.androidVersion || '?'}
          </div>
        </div>
        <button class="btn btn-primary btn-select-dev" data-serial="${d.serial}" style="padding: 6px 12px; font-size: 12px;">
          ${activeDevice && activeDevice.serial === d.serial ? '✓ Selecionado' : 'Selecionar'}
        </button>
      </div>
    `).join('');

    document.querySelectorAll('.btn-select-dev').forEach((btn) => {
      btn.addEventListener('click', (e) => {
        const serial = e.target.getAttribute('data-serial');
        const found = allDevices.find((d) => d.serial === serial);
        if (found) {
          activeDevice = found;
          refreshDevices();
        }
      });
    });
  }

  refreshDevices();
  setInterval(refreshDevices, 4000);

  if (btnRestartAdb) {
    btnRestartAdb.addEventListener('click', async () => {
      appendLog('ADB', 'Reiniciando servidor ADB...');
      await window.api.restartAdb();
      refreshDevices();
    });
  }

  if (btnStartMirror) {
    btnStartMirror.addEventListener('click', async () => {
      if (!activeDevice) return alert('Nenhum dispositivo selecionado!');
      appendLog('Mirror', 'Iniciando espelhamento no frame principal do DroidDock...');
      const options = {
        maxSize: Number(ctrlRes ? ctrlRes.value : 1080),
        maxFps: Number(ctrlFps ? ctrlFps.value : 60),
        bitrate: ctrlBitrate ? ctrlBitrate.value : '16M',
        audio: ctrlAudio ? ctrlAudio.checked : true,
        stayAwake: ctrlStayAwake ? ctrlStayAwake.checked : true,
        showTouches: ctrlShowTouches ? ctrlShowTouches.checked : false,
      };
      if (placeholderMain) placeholderMain.style.display = 'none';
      const res = await window.api.startScrcpy(activeDevice.serial, options, 'main');
      if (!res.ok) alert('Erro ao iniciar scrcpy: ' + res.error);
      else {
        setTimeout(notifyBoundsMain, 200);
        setTimeout(notifyBoundsMain, 600);
        setTimeout(notifyBoundsMain, 1200);
      }
    });
  }

  if (btnStopMirror) {
    btnStopMirror.addEventListener('click', async () => {
      appendLog('Mirror', 'Parando espelhamento...');
      await window.api.stopScrcpy();
      if (placeholderMain) placeholderMain.style.display = 'flex';
    });
  }

  if (btnOpenStudio) {
    btnOpenStudio.addEventListener('click', async () => {
      if (!activeDevice) return alert('Nenhum dispositivo selecionado!');
      appendLog('Studio', 'Abrindo Studio isolado com moldura para ' + activeDevice.serial);
      const options = {
        maxSize: Number(ctrlRes ? ctrlRes.value : 1080),
        maxFps: Number(ctrlFps ? ctrlFps.value : 60),
        bitrate: ctrlBitrate ? ctrlBitrate.value : '16M',
        audio: ctrlAudio ? ctrlAudio.checked : true,
        stayAwake: ctrlStayAwake ? ctrlStayAwake.checked : true,
      };
      await window.api.openStudio(activeDevice.serial, options);
      await window.api.startScrcpy(activeDevice.serial, options, 'studio');
    });
  }

  if (btnScreenshot) {
    btnScreenshot.addEventListener('click', async () => {
      if (!activeDevice) return alert('Nenhum dispositivo selecionado!');
      appendLog('ADB', 'Capturando tela de ' + activeDevice.serial + '...');
      const res = await window.api.takeScreenshot(activeDevice.serial);
      if (res.ok) {
        appendLog('ADB', 'Captura salva em: ' + res.file);
        await window.api.showItemInFolder(res.file);
      } else {
        alert('Erro na captura de tela: ' + res.error);
      }
    });
  }

  if (btnRecordToggle) {
    btnRecordToggle.addEventListener('click', async () => {
      if (!activeDevice) return alert('Nenhum dispositivo selecionado!');
      if (!isRecording) {
        appendLog('Record', 'Iniciando gravacao de tela...');
        const res = await window.api.recordScrcpy(activeDevice.serial, {
          recordFormat: 'mp4',
          recordFps: Number(ctrlFps ? ctrlFps.value : 60),
          bitrate: ctrlBitrate ? ctrlBitrate.value : '16M',
        });
        if (res.ok) {
          isRecording = true;
          btnRecordToggle.textContent = '⏹ Stop Record';
          btnRecordToggle.style.backgroundColor = '#dc2626';
          appendLog('Record', 'Gravando para: ' + res.file);
        } else {
          alert('Erro ao gravar tela: ' + res.error);
        }
      } else {
        appendLog('Record', 'Parando gravacao...');
        await window.api.stopRecord();
        isRecording = false;
        btnRecordToggle.textContent = '🔴 Record';
        btnRecordToggle.style.backgroundColor = '';
      }
    });
  }

  if (btnInstallApk) {
    btnInstallApk.addEventListener('click', async () => {
      if (!activeDevice) return alert('Nenhum dispositivo selecionado!');
      appendLog('ADB', 'Abrindo seletor de APK para instalacao...');
      const res = await window.api.installApk(activeDevice.serial);
      if (res.ok) {
        appendLog('ADB', 'APK instalado com sucesso!');
        alert('APK instalado com sucesso!');
      } else if (!res.canceled) {
        alert('Erro ao instalar APK: ' + res.error);
      }
    });
  }

  if (btnConnectWifi) {
    btnConnectWifi.addEventListener('click', async () => {
      if (!activeDevice) return alert('Nenhum dispositivo selecionado!');
      appendLog('Wi-Fi', 'Ativando modo TCP/IP na porta 5555...');
      const tcpRes = await window.api.enableTcpip(activeDevice.serial);
      if (tcpRes.ok && tcpRes.ip) {
        const address = `${tcpRes.ip}:5555`;
        appendLog('Wi-Fi', `Conectando sem fio a ${address}...`);
        const connRes = await window.api.connectWifi(address);
        if (connRes.ok) {
          alert(`Conectado via Wi-Fi em ${address}! Pode desconectar o cabo USB.`);
          refreshDevices();
        } else {
          alert('Erro ao conectar via Wi-Fi: ' + connRes.error);
        }
      } else {
        const manualIp = prompt('Digite o IP do dispositivo (ex: 192.168.1.50:5555):');
        if (manualIp) {
          const connRes = await window.api.connectWifi(manualIp);
          if (connRes.ok) alert('Conectado via Wi-Fi em ' + manualIp);
          else alert('Falha ao conectar: ' + connRes.error);
        }
      }
    });
  }

  if (btnOpenFolder) {
    btnOpenFolder.addEventListener('click', async () => {
      await window.api.openPath();
    });
  }

  window.api.onScrcpyState((data) => {
    if (data && data.running) {
      setTimeout(notifyBoundsMain, 200);
      setTimeout(notifyBoundsMain, 600);
    } else {
      if (placeholderMain) placeholderMain.style.display = 'flex';
    }
  });
});
