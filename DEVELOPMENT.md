# DroidDock — Relatorio de Desenvolvimento e Arquitetura

> **Atualização 26/07/2026 — migração concluída para Tauri 2 + React/TypeScript.**
>
> A implementação Electron/Koffi descrita nas seções históricas abaixo foi substituída porque falhava ao iniciar o scrcpy e não oferecia uma base nativa sustentável. Ela foi preservada apenas como referência de testes legados em `src/main`; a aplicação executada por `npm start` agora é exclusivamente Tauri/Rust + React/TypeScript.

## Migração Tauri — execução atual

### O que foi implementado

- `src-tauri/`: backend Rust que controla `adb.exe` e `scrcpy.exe` diretamente, sempre com `CREATE_NO_WINDOW` para não abrir terminal.
- `ui/`: frontend React + TypeScript, Vite e visual inspirado na referência: painel de dispositivo, espelhamento central com moldura, controles de qualidade e ações rápidas.
- `scrcpy` é incorporado no painel usando Win32 (`EnumWindows`, `SetParent`, estilos `WS_CHILD` e `MoveWindow`) a partir do HWND da janela Tauri. Os limites são atualizados com `ResizeObserver`.
- `Studio`: janela Tauri declarada e inicialmente oculta, sem controles do dashboard, com moldura para OBS. Ela reivindica uma única vez a sessão pendente persistida no backend, evitando corrida durante a primeira abertura.
- Perfis JSON locais, informações do dispositivo, Home/Voltar/Recentes/Tela/Girar, screenshot, APK, ADB Wi-Fi e log de saída do scrcpy.
- Todos os binários da pasta `scrcpy-win64-v4.1` são incluídos como recursos do pacote Tauri, inclusive DLLs e `scrcpy-server`.

### Erros encontrados e corrigidos nesta migração

| Erro | Causa confirmada | Correção |
| --- | --- | --- |
| `Erro ao iniciar scrcpy: Invalid argument` | A camada Electron construía/injetava a sessão de modo frágil. | Backend Rust usa lista de argumentos validada para scrcpy 4.1 (`--video-codec h264`, `--window-borderless`, sem shell). |
| Espelhamento fora do aplicativo | `SetParent` era controlado pelo processo Electron e tinha dependência de handle do DOM. | O processo e o embedding agora são supervisionados pelo backend Tauri, com limites físicos enviados pelo frontend. |
| Cargo ausente no PATH | Rustup já existia, mas seus binários não estavam no PATH da sessão. | Toolchain MSVC validado em `C:\Users\Hugo Rios\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin`. |
| Studio em branco | Uma webview dinâmica não recebia o asset de desenvolvimento. | `studio.html` é página Vite dedicada e a janela Studio é declarada no manifesto Tauri. |
| Studio não recebia a sessão na primeira abertura | Evento podia ser disparado antes do React montar. | Pedido de sessão é persistido no estado Rust e reivindicado uma única vez por polling seguro no Studio. |

### Validação real realizada

- Tablet conectado detectado: Samsung `SM-P619`, serial `RX2T70165JE`, Android 14 / SDK 34, `1200x2000`, USB.
- Espelhamento iniciado pela UI e exibido **dentro** da moldura no painel principal; não abriu uma janela solta.
- Ação Home enviada pela UI e refletida na tela do tablet.
- Captura ADB gerada em `C:\Users\Hugo Rios\Pictures\DroidDock\DroidDock-20260726-042146.png`.
- Interface principal e janela Studio inspecionadas via Computer Use.
- `npm run build`: aprovado; `cargo check` (em `src-tauri`): aprovado; `npm test`: 9/9 testes legados aprovados.

### Correção posterior — sincronização de redimensionamento (26/07/2026)

- Corrigido o espelhamento que ficava na posição anterior após redimensionar a janela: `ResizeObserver` não notifica quando apenas a posição do painel muda em um grid.
- Criado `useMirrorBoundsSync` no frontend: combina `ResizeObserver`, evento `Window.onResized` do Tauri, `window.resize`, `visualViewport` e debounce de 56 ms para sempre enviar o último retângulo do viewport ao backend.
- Corrigida a ordem Z do HWND reparentado para que o scrcpy fique acima da webview do Studio.
- Isolada a largura mínima do dashboard da janela Studio (`body:has(.studio-shell)`), evitando corte horizontal da moldura em uma janela estreita.
- Validação Computer Use: sessão ativa testada em janela estreita e maximizada; em ambos os casos a imagem continuou alinhada dentro da moldura. Handoff automático para Studio e renderização do vídeo acima da webview também foram exercitados.

### Como executar e gerar o instalador

```powershell
npm start                 # desenvolvimento Tauri
npm run build             # TypeScript + bundle Vite
npm test                  # testes Node legados
npm run package           # instalador Windows (NSIS)
```

---

Este documento registra o processo de desenvolvimento do **DroidDock**, um companion desktop para Android focado em produtividade, controle de dispositivos via ADB, espelhamento scrcpy e gravacao isolada em modo Studio com moldura simulada.

---

## 1. Visao Geral e Requisitos

### Requisitos Principais:
1. **Controle Total do Dispositivo & Espelhamento Embutido no App:** Interface baseada exatamente na imagem de referencia (Image #2), onde o espelhamento do celular roda **DENTRO** do aplicativo, centralizado em uma moldura de smartphone com notch/camera, ladeado pelo card de informacoes do dispositivo a esquerda e pelos controles de espelhamento a direita.
2. **Modo Studio / Foco com Moldura Isolada:** Janela dedicada independente com moldura simulada de smartphone (com notch/câmera, cantos arredondados e sombras 3D) que integra o espelhamento do `scrcpy` via Win32 embedding (`SetParent`). Permite gravar exclusivamente a moldura e o celular (por exemplo, no OBS ou gravador de tela) sem capturar menus ou configuracoes do aplicativo.
3. **Gravacao e Captura Direta:** Atalhos para captura de tela (screencap) e gravacao direta via scrcpy (`--record`), salvando automaticamente na pasta do usuario (`Videos/DroidDock`).
4. **Suporte a Conexao Sem Fio (Wi-Fi TCP/IP):** Ativacao automatica de porta TCP 5555 e suporte a pareamento Wi-Fi.
5. **Logs & Debugging:** Visualizador de logs em tempo real (scrcpy) e streamer de `adb logcat` integrado no painel.

---

## 2. Escolha da Arquitetura Tecnica

### Por que Electron + Node.js em vez de Tauri/Rust?
No ambiente de desenvolvimento local, ferramentas de compilacao Rust (`cargo`/`rustc`) nao estavam instaladas no `PATH`. Para garantir um produto 100% executavel e imediato sem dependencias externas de compilacao C++/Rust, optou-se pelo **Electron v33**, utilizando a biblioteca nativa `koffi` para interop via FFI com a `user32.dll` do Windows (Win32 API).

### Arquitetura de Janelas & Embedding:
- **Painel Principal (`mainWindow`):** Layout de 3 colunas exatamente como na referencia:
  - **Esquerda:** Card com resumo do dispositivo ativo (`SM-P619`, status `USB/Wi-Fi`, bateria %, versao do Android, resolucao real).
  - **Centro:** Moldura de smartphone simulada contendo o elemento `#embeddedHostMain`. Quando o espelhamento é iniciado, o processo do `scrcpy.exe` é reparentado via Win32 `SetParent` para dentro desse elemento, mantendo a tela do celular dentro da interface principal do app.
  - **Direita:** Controles de espelhamento (Resolucao, FPS, Bitrate, Audio, Borderless, Always on top, Show device frame).
  - **Rodape:** Barra de acoes rapidas (Start Mirror, Restart, Screenshot, Record, Install APK, Connect Wi-Fi) e caixa de comando dinâmico do `scrcpy`.
- **Janela Studio (`studioWindow`):** Janela independente com proporcao ajustavel e molduras alternaveis (Modern, Minimal, Tablet, Borderless) para capturas isoladas em softwares de transmissao como OBS.

---

## 3. Passo a Passo do Desenvolvimento

### Passo 1: Mapeamento de Binarios e Ambiente
- Mapeado o executavel embarcado `scrcpy.exe` e `adb.exe` localizados em `./scrcpy-win64-v4.1/`.
- Criado `src/main/paths.js` para detectar automaticamente a pasta do scrcpy embarcado sem depender do ADB instalado no sistema.

### Passo 2: Wrapper ADB NATIVO (`src/main/adb.js`)
- Criada a classe `AdbClient` para interagir com o `adb.exe`.
- Implementado parser de dispositivos (`parseDevices`) tratando conexoes USB e TCP/IP.
- Implementado parser de bateria (`parseBattery`) extraindo `level`, `temperature` e status de carregamento via `dumpsys battery`.
- Adicionadas funcoes para captura de tela (`screencap`), instalacao de APKs (`pm install`), controle de chaves (`input keyevent`), rotacao de tela, streaming de `logcat` e TCP/IP (`adb tcpip 5555` + `adb connect`).

### Passo 3: Gerenciamento do Scrcpy e Win32 Embedding (`src/main/scrcpy.js` e `src/main/win32.js`)
- Criado `ScrcpyManager` para controle de ciclo de vida do processo `scrcpy.exe`.
- Suporte a presets (`development`, `recording`, `latency`, `wifi`, `readonly`).
- Integracao Win32 usando `koffi` para reparentar a janela do scrcpy tanto para o painel principal quanto para a janela Studio (`SetParent`, `SetWindowLongW`, `SetWindowPos`).

### Passo 4: Persistencia de Configuracoes (`src/main/store.js`)
- Implementado sistema de configuracoes salvas em `%APPDATA%/droiddock-settings.json`.

### Passo 5: Interface Principal e Studio (`src/renderer/`)
- Criado visual moderno idêntico ao design de referencia (Dark Slate Palette `#0b0d10`, `#181c24`, `#22c55e`).
- Criado visualizador em tempo real do comando scrcpy gerado dinamicamente (`scrcpy -s ...`).
- Criada a tela Studio (`studio.html` e `studio.js`) com molduras customizaveis (Modern Phone, Minimalist, Tablet, Borderless).

### Passo 6: Suite de Testes Automatizados (`tests/`)
- Criados 9 testes unitarios automatizados cobrindo `paths`, `adb`, `scrcpy` e `store`.
- Todos os 9 testes passaram com 100% de sucesso (`npm test`).

---

## 4. Testes Reais com o Tablet Conectado (Evidência ADB)

Durante o desenvolvimento, foram executados testes com o tablet conectado via ADB:
- **Dispositivo Detectado:** Samsung Galaxy Tab A8 (`SM-P619`)
- **Serial:** `RX2T70165JE`
- **Versao do Android:** Android 14 (SDK 34)
- **Resolucao Real:** 1200 x 2000 px
- **Status da Bateria:** 52% (Carregando via USB, Temp 29.6°C)

---

## 5. Problemas Encontrados e Solucoes

| Problema / Erro Possivel | Causa | Solucao Implementada |
| :--- | :--- | :--- |
| `cargo` / `rustc` nao encontrados | Ausencia do toolchain Rust na maquina | Migrado para Electron + Koffi (Win32 FFI) |
| Janela do scrcpy flutuando fora do app | Faltava indicar `mainWindow` como HWND pai no "Start Mirror" | Atualizado `main.js` e `app.js` com `SetParent` no container central do app |
| Jammed Win32 Handle no scrcpy | Janela do scrcpy fechava antes do reparenting | Adicionada rotina de retry com timeout em `waitForWindow` |
| Formato de teste do Node test runner | `node --test tests/` esperava padrao de arquivo explicito | Atualizado `package.json` para `node --test tests/*.test.js` |
| Path com espacos no Windows | Argumentos com espaco ao chamar adb/scrcpy | Utilizado `spawn`/`execFile` com array de argumentos |

---

## 6. Como Executar o Projeto

```bash
# Executar aplicativo em modo de desenvolvimento
npm start

# Executar a suíte de testes unitários automatizados
npm test
```
