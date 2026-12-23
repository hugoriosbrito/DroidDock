<div align="center">
  <img src="ui/public/icon.png" width="112" alt="Logo do DroidDock" />

  <h1>DroidDock</h1>
  <p><em>Por Hugo Rios</em></p>

  <p><strong>Seus dispositivos Android. Um só espaço. Sem bagunça.</strong></p>
  <p>Um companion desktop local-first para desenvolvedores e QA Android: espelhe telas a 60 FPS,<br/>
  pareie por Wi-Fi, inspecione tráfego HTTPS, audite acessibilidade e conecte agentes de IA via MCP.</p>

  <p>
    <img src="https://img.shields.io/badge/vers%C3%A3o-0.3.1-brightgreen" alt="Versão 0.3.1" />
    <img src="https://img.shields.io/badge/licen%C3%A7a-GPL--3.0--or--later-blue" alt="Licença: GPL-3.0-or-later" />
    <img src="https://img.shields.io/badge/feito%20com-Tauri%202-24C8DB" alt="Feito com Tauri 2" />
    <img src="https://img.shields.io/badge/plataforma-Windows-0078D6" alt="Plataforma: Windows" />
    <img src="https://img.shields.io/badge/100%25-local-35A55A" alt="100% local" />
  </p>

  <p>
    🇬🇧 <a href="./README.md">English</a>&nbsp;&nbsp;·&nbsp;&nbsp;🇧🇷 Português
  </p>
</div>

<br/>

<p align="center">
  <img src="docs/screenshots/devices-light.png" width="49%" alt="Tela de Dispositivos do DroidDock, tema claro" />
  <img src="docs/screenshots/devices-dark.png" width="49%" alt="Tela de Dispositivos do DroidDock, tema escuro" />
</p>

## O que é o DroidDock?

Cansado de alternar entre cinco abas de terminal, abrir o Android Studio só pra
subir um emulador, rodar um proxy separado e digitar comandos `adb` na mão toda
vez que vai depurar um app? Esse é o DroidDock numa frase: todos os seus
aparelhos Android — físicos ou emuladores, por USB ou Wi-Fi — reunidos num
único workspace nativo e rápido.

Sem conta, sem nuvem, sem telemetria. O DroidDock já vem com `adb` e
`scrcpy-server` v4.1 embutidos no instalador. Conecte o cabo ou aponte a câmera
pro QR code e, em segundos, você já está espelhando a tela, inspecionando rede,
navegando arquivos ou controlando o aparelho direto pelo seu agente de IA.

## ✨ Por que você vai gostar

- 📱 **Espelhamento a 60 FPS com aceleração de hardware**: transmite H.264 do `scrcpy-server` v4.1 direto para um canvas OffscreenCanvas (WebCodecs/WebGL2) com toque, rolagem, teclado e área de transferência em `<1 ms`
- 🔄 **Retrato, paisagem e Janela de captura**: o palco se adapta automaticamente ao girar o celular, além de uma Janela de captura limpa e isolada pronta para OBS e apresentações
- 📶 **Pareamento Wi-Fi por QR code sem cabo**: conecte aparelhos Android 11+ lendo o QR code ou digitando o código, com roteamento LAN inteligente que contorna VPNs e Tailscale
- 🔁 **Reconexão automática** quando o cabo ou o Wi-Fi caem, com os celulares pareados salvos no app e o espelhamento voltando sozinho
- 👥 **Vários celulares lado a lado** no Live, até quatro, adicionados pelo botão do topo
- 📋 **Capturas e gravações prontas para colar** com Ctrl+C, além de um botão que abre a pasta delas
- 🛎️ **Continua na bandeja** quando a janela é fechada, para o celular não desconectar
- 🤖 **Servidor MCP embutido com conexão em 1 clique**: expõe mais de 100 ferramentas Android via HTTP JSON-RPC (`127.0.0.1:41735/mcp`) e detecta + configura automaticamente agentes locais (Claude Code, Claude Desktop, Cursor, Codex, Windsurf, Gemini CLI, VS Code, OpenCode) junto com a skill do DroidDock
- 🖥️ **Gerenciador de AVDs e catálogo do SDK**: crie, inicie acompanhando o boot, pare, salve snapshots e exclua emuladores — e instale imagens de sistema sem precisar abrir o Android Studio
- 🌐 **Inspetor de rede MITM HTTPS**: capture requisições HTTP/HTTPS ao vivo com geração de CA local, instalação no aparelho, perfis de throttling, exportação HAR e cópia como cURL
- 📁 **Explorador de arquivos e dados**: navegue pelo armazenamento com barra de caminho nativa, envie e baixe arquivos, crie pastas e acompanhe o espaço livre
- 📊 **Monitor de desempenho ao vivo**: acompanhe percentis reais de FPS (`p50`/`p90`/`p99`), taxa de jank, CPU, memória e ranking de processos em janela deslizante
- 🎨 **Comparação visual de design**: sobreponha referências PNG/Figma sobre a tela ao vivo com opacidade, diff de pixels, lado a lado, divisória arrastável, lupa, grade, régua e leitor de contraste
- ♿ **Auditoria de acessibilidade (WCAG)**: lê a árvore real do `uiautomator`, roda mais de 15 detectores WCAG, destaca os nós no screenshot e toca o elemento direto no aparelho
- 🐛 **Bundles de bug em um clique**: empacota screenshot, buffer do logcat, `dumpsys`, dados do aparelho e linha do tempo de ações num único pacote pronto para compartilhar
- 📜 **Apps, Logcat e Intents**: instale/abra/pare/limpe/desinstale APKs, acompanhe o logcat virtualizado filtrando por PID do pacote com agrupamento de crashes, e dispare intents prontas ou personalizadas
- 🎛️ **Controles do dispositivo**: alterne conectividade, simule bateria, escala de fonte, tema escuro, rede celular, localização GPS e botões físicos
- ⌨️ **Paleta de comandos (`Ctrl+K`)**: navegue entre abas, controle o espelhamento, aplique presets ou envie teclas Android sem tirar a mão do teclado
- 🌐 **Inglês e português**: troque o idioma a qualquer momento no rodapé da barra lateral
- 🌓 **Temas claro e escuro** pensados para longas sessões de desenvolvimento
- 🔒 **Local-first e privado**: toda a comunicação acontece localmente via ADB, WebSocket e loopback HTTP. A única conexão que o app faz por conta própria com a internet é a consulta de versões novas no GitHub

## 📸 Veja funcionando

<details open>
<summary><strong>Desempenho, Arquivos e Inspetor de Rede</strong></summary>
<br/>

<p align="center">
  <img src="docs/screenshots/performance-dark.png" width="32%" alt="Tela de Desempenho" />
  <img src="docs/screenshots/files-dark.png" width="32%" alt="Tela de Arquivos e dados" />
  <img src="docs/screenshots/network-dark.png" width="32%" alt="Tela do Inspetor de Rede" />
</p>

</details>

## 🧭 Status

O DroidDock **0.3.1** está disponível para Windows em um instalador NSIS
autônomo (`.exe`) com `adb` e `scrcpy` v4.1 já embutidos — sem precisar
configurar variáveis de ambiente manualmente. Baixe o instalador mais recente
em [GitHub Releases](https://github.com/hugoriosbrito/DroidDock/releases/latest).

A partir da 0.3.1, o DroidDock procura versões novas no GitHub sozinho. Quando
existe uma, o botão **Atualizar** aparece na barra de título, e as Configurações
têm a verificação manual. O instalador é comparado com o SHA-256 publicado antes
de abrir.

> **Aviso:** o Windows SmartScreen pode exibir um alerta até o binário ter
> assinatura de código. Clique em **Mais informações → Executar assim mesmo** se
> tiver baixado diretamente da página oficial de Releases no GitHub.

### Baixar / gerar o instalador

```bash
npm install
npm run package     # → src-tauri/target/release/bundle/nsis/DroidDock_*_x64-setup.exe
```

## 🤝 Contribuindo & rodando a partir do código-fonte

Quer explorar o código, corrigir algo ou rodar o DroidDock a partir do
repositório? Aqui está tudo o que você precisa.

<details>
<summary><strong>Começando rápido</strong></summary>
<br/>

Você vai precisar do [Node.js](https://nodejs.org) (20+) e do
[Rust](https://rustup.rs) instalados. No Windows, também é necessário o
[Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
com o workload **Desktop development with C++** (para MSVC + WebView2).

```bash
git clone https://github.com/hugoriosbrito/DroidDock.git
cd DroidDock
npm install
npm start
```

Pronto: o DroidDock abre em modo de desenvolvimento com hot reload. Conecte um
aparelho via USB ou clique em **Parear dispositivo** para conectar por Wi-Fi.

</details>

<details>
<summary><strong>Pouco espaço no drive <code>C:</code>?</strong></summary>
<br/>

```powershell
$env:CARGO_HOME = "D:\cargo-home"
$env:CARGO_TARGET_DIR = "D:\caminho\para\DroidDock\src-tauri\target"
$env:TEMP = "D:\Temp"
$env:TMP = "D:\Temp"
```

Overrides locais do linker podem ficar em `.cargo/config.toml` (ignorado pelo git).

</details>

<details>
<summary><strong>Rodando testes &amp; gerando o instalador de release</strong></summary>
<br/>

```bash
npm test                                          # testes unitários do frontend e parsers
cargo test --manifest-path src-tauri/Cargo.toml   # testes do backend Rust
npm run package                                   # instalador NSIS Windows (setup.exe)
```

</details>

<details>
<summary><strong>Como é construído</strong></summary>
<br/>

| Camada       | Tecnologia                                              |
| ------------ | ------------------------------------------------------- |
| Shell        | [Tauri 2](https://tauri.app) + Rust                     |
| Frontend     | React 19 + TypeScript + Vite                            |
| Espelhamento | `scrcpy-server` v4.1 H.264 + WebCodecs / WebGL2 Worker  |
| Transporte   | ADB smart-socket direto + WebSocket binário em loopback |
| Rede         | Proxy MITM embutido em Rust (`rustls` + `rcgen` + `ring`) |
| IA / Agentes | Servidor MCP HTTP JSON-RPC 2.0 embutido (`127.0.0.1`)   |

```text
ui/                         # Interface React 19 + TypeScript e worker WebCodecs
src-tauri/                  # Backend Rust Tauri 2 (ADB, scrcpy, proxy, MCP, mDNS Wi-Fi)
  nsis/                     # Hooks do instalador NSIS (encerra adb embutido em updates)
scrcpy-win64-v4.1/          # Binários adb e scrcpy v4.1 empacotados
tests/                      # Testes unitários Node (logcat, a11y, design diff, pareamento Wi-Fi)
docs/                       # Capturas de tela e notas de arquitetura
```

</details>

Issues, ideias e pull requests são todos bem-vindos.

## 📄 Licença

Copyright (c) 2026 Hugo Rios

O DroidDock é software livre: você pode redistribuí-lo e/ou modificá-lo sob os
termos da [GNU General Public License](./LICENSE), publicada pela Free Software
Foundation, na versão 3 da licença ou (a seu critério) qualquer versão posterior.
Ele é distribuído SEM NENHUMA GARANTIA; veja a licença para os detalhes.

As versões até a v0.2.0, inclusive, foram publicadas sob a licença MIT e continuam
disponíveis nesses termos.

Os binários em `scrcpy-win64-v4.1/` são software de terceiros e mantêm a própria
licença ([Apache-2.0](./scrcpy-win64-v4.1/LICENSE.txt)).

<div align="center">
<sub>Construído com Tauri, Rust, React e scrcpy. Sem conta, sem nuvem, sem telemetria.</sub>
</div>
