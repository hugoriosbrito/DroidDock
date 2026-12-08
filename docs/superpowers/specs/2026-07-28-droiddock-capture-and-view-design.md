# DroidDock: captura, visualizacao e ferramentas

## Objetivo

Corrigir a experiencia de espelhamento no modo de desenvolvimento: video nitido
na resolucao nativa, moldura de aparelho visivel, modos de visualizacao claros,
ferramentas separadas e uma Janela de captura confiavel.

## Decisoes aprovadas

- A sessao padrao usa a resolucao nativa do Android (`maxSize: 0`), sem reduzir
  um display 1080x2400 para 864x1920 antes de amplia-lo na interface.
- O video incorporado recebe um recorte arredondado no HWND nativo do scrcpy.
  O frame CSS permanece ao redor do recorte e nunca deve ser coberto pelo video.
- O preview em Dispositivos nao mostra texto de estado abaixo do frame.
- Os modos de visualizacao sao Moldura, Sem moldura, Tela cheia e Paisagem.
- Espelhamento e a pagina dedicada para uma visualizacao ampliada.
- Ferramentas concentra captura, instalacao de APK por seletor nativo, conexao
  Wi-Fi, copia do comando e os modos de visualizacao.
- Studio passa a se chamar Janela de captura. Ela usa um asset interno, possui
  controles nativos de fechamento e nao depende do servidor Vite quando for
  distribuida.

## Limites tecnicos

- O scrcpy e uma janela Win32 reparentada. `border-radius` do DOM nao recorta
  esse HWND; o backend deve aplicar uma regiao arredondada nativa depois de cada
  redimensionamento.
- O seletor de APK usa um dialogo de arquivo nativo no Windows e retorna apenas
  caminhos `.apk` para o comando ADB ja existente.
- A Janela de captura deve parar somente a sessao que ela possui ao fechar;
  fechar a janela principal continua encerrando o aplicativo inteiro.

## Validacao

- Testes Rust para resolucao nativa, recorte nativo e escolha de APK.
- Build TypeScript e cargo test.
- Execucao com `npm start`, abertura e fechamento da Janela de captura, e
  verificacao manual da moldura, fullscreen, paisagem e instalador de APK.
