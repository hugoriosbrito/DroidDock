# DroidDock — interface baseada na referência

## Objetivo

Aplicar a referência fornecida como a linguagem visual única do DroidDock. A tela
Dispositivos será a composição de referência em escala desktop; Espelhamento,
Ferramentas, Logs e Configurações reaproveitarão a mesma barra lateral, título,
superfícies, controles e escala tipográfica. O trabalho é somente de interface:
os comandos Tauri/ADB/scrcpy existentes continuam sendo a fonte de verdade.

## Escopo visual

- Janela desktop escura, com barra superior de 60 px, marca DroidDock à esquerda
  e controles de janela à direita.
- Barra lateral fixa de 212 px, navegação com ícone de traço fino, estado ativo
  verde e cartão de servidor ADB no rodapé.
- Área central com fundo grafite sutil, grade de 24 px e componentes de borda
  discreta, raio de 14 px e texto em cinza claro.
- Tipografia de interface próxima de Segoe UI Variable; mono apenas no comando e
  logs. O verde fica reservado a conexão, seleção e ação primária.
- Ícones virão da biblioteca instalada; não serão desenhados em CSS ou SVG manual.

## Dispositivos

1. A faixa de status mostra `ADB Status`, selo Connected e o seletor de aparelho.
2. O cartão superior apresenta foto/ícone do dispositivo, modelo, ligação USB,
   versão Android, resolução, bateria e serial em duas colunas.
3. O espelhamento fica centralizado, alto e com uma moldura física de aparelho.
   A superfície nativa do scrcpy continua a ocupar exclusivamente o retângulo de
   vídeo; a moldura não intercepta toque, mouse ou teclado.
4. O painel direito fica reservado a Mirror Controls: resolução, FPS, bitrate,
   áudio, borderless, always on top, moldura e Advanced recolhível.
5. A faixa inferior contém as ações da referência: iniciar/parar, reiniciar,
   captura, gravar, instalar APK, conectar Wi-Fi e menu de mais ações. O comando
   scrcpy e o botão de copiar ocupam o rodapé.

## Outras abas

- **Espelhamento:** palco maior, os mesmos controles à direita e ações no rodapé.
- **Ferramentas:** grupos operacionais para atalhos Android, orientação, modos de
  visualização, instalação de APK e conexão Wi-Fi; não mistura o resumo de um
  dispositivo com os controles de espelhamento.
- **Logs:** terminal em painel único, filtro de nível, limpar e copiar, mantendo
  a escala visual da referência.
- **Configurações:** preferências de ADB, scrcpy, aparência e perfis em seções
  simples, sem cartões aninhados.

## Janela de captura

Ela continua deliberadamente mínima: apenas o espelhamento e a moldura, em
tamanho maior. Sem texto, barra de ação ou controles sobrepostos. Escape e o X
nativo fecham a janela; esse fechamento para a sessão scrcpy de forma idempotente.

## Estados e erros

- Ações bem-sucedidas ficam silenciosas quando não exigirem confirmação visual.
- Erros aparecem em uma faixa única, curta e fechável, sem gerar notificações a
  cada comando válido.
- Botões que dependem de aparelho autorizado ficam desabilitados quando não há
  conexão. A seleção de APK abre o seletor nativo e cancelamento não é erro.
- Todos os controles mantêm foco visível, hover e estado desabilitado.

## Limites técnicos

- Não alterar a semântica dos comandos Rust já existentes, exceto se a inspeção
  demonstrar que for necessário para manter a janela de captura fechável.
- Não gerar instalador; validar em `npm start`/Tauri dev.
- O layout deve manter a posição medida do viewport de vídeo, pois o scrcpy é uma
  janela filha nativa e não um elemento HTML.

## Verificação

1. TypeScript/Vite: `npm run build`.
2. Rust: `cargo test` em `src-tauri` com Cargo disponível.
3. Dev: `npm start`; verificar as cinco abas, toggles, seletor de APK e ciclo
   iniciar/parar.
4. Design QA: comparar a captura da tela Dispositivos no mesmo viewport da
   referência e corrigir diferenças P0–P2 antes da entrega.

## Revisão da especificação

Não há itens pendentes, alternativas implícitas ou mudanças de backend previstas.
O escopo cabe em uma implementação coordenada de interface e não depende de uma
nova arquitetura de dados.
