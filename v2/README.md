# Vibe Dither 2.2

Abra **Vibe Dither V2.exe** na raiz do projeto. A janela reúne o terminal e a imagem e aparece no Alt+Tab. Comece com o planeta de demonstração ou abra um arquivo com **O**.

## Atalhos

| Tecla ou gesto | Ação |
| --- | --- |
| O, V ou arrastar um arquivo | Abrir pelo Windows, colar imagem ou carregar arquivo |
| D / A / I / E | Dither, Adjust, Ink e Export. As abas aceitam clique |
| Tab / Shift+Tab | Próxima aba ou anterior |
| Setas verticais | Escolher controle |
| Setas horizontais | Alterar valor. Segure Shift para passos maiores |
| Enter / Esc | Abrir lista, confirmar ou cancelar |
| Clique ou arraste | Escolher opções ou mudar valores nas barras |
| R / Shift+R | Restaurar o controle ou todas as configurações |
| Ctrl+Z / Ctrl+Y | Desfazer ou refazer |
| P / L | Guardar ou recuperar um visual, incluindo opções de saída |
| B | Comparar com o original. A exportação mantém o efeito |
| Z ou clique duplo na imagem | Alternar entre encaixar e 100% |
| + e − / roda na imagem / 1 e 2 | Mudar o zoom por passos exatos, de 1:3 para 1:2, 100%, 200%, 300% e assim por diante |
| Arrastar a imagem / Ctrl+setas | Deslocar a área ampliada |
| Espaço / [ e ] / Home | Pausar ou reproduzir, pular cinco segundos ou voltar ao início |
| Vírgula / ponto | Pausar e recuar ou avançar um quadro. Com Shift, mover dez quadros |
| T | Alternar a velocidade da prévia entre 0,25×, 0,5×, 1× e 2× |
| Clique na linha do tempo | Pausar e ir ao trecho selecionado |
| Ctrl+S / Esc | Salvar ou cancelar a exportação em andamento |
| F1 ou ? / Q | Ajuda ou sair |

O encaixe escolhe a maior ampliação inteira que cabe na janela. Se a imagem for maior que a área disponível, a prévia mostra uma amostra a cada dois, três ou mais pixels. Use **100%** para conferir cada pixel. O zoom e a velocidade da prévia não alteram a exportação.

## Retículas e cores

- **Halftone** desenha uma grade de círculos, losangos ou quadrados. Spacing separa os centros e Dot size muda o tamanho das marcas. Ink gain controla o peso dos tons escuros. Com Source RGB, ajuste os ângulos vermelho, verde e azul separadamente.
- **Stippling** distribui pontos de diâmetro e densidade variáveis. A mesma semente mantém os pontos estáveis entre quadros.
- **Line screen** converte tons em espessura das linhas. Aumente Transition para suavizar mudanças bruscas.
- **Bayer, Random e Threshold** usam uma matriz ordenada, grão fixo e cortes tonais, respectivamente. Floyd-Steinberg, Atkinson e Stucki espalham o erro pelos pixels vizinhos. Continuous mantém transições contínuas.
- **Ink → Custom** usa uma paleta de cores fixas. Em Bit depth, 1, 2, 3 e 4 bits dão 2, 4, 8 e 16 cores. Clique numa caixa ou escolha Color slot e ajuste matiz, saturação e brilho. O asterisco identifica a cor selecionada.
- **Add colors (Insert)** sobe um bit e preenche as novas caixas com cores intermediárias. **Remove colors (Delete)** desce um bit. Ctrl+Z desfaz a mudança. Os atalhos + e − ficam reservados ao zoom.
- Em Halftone, Stippling e Line screen, escolha **Ink → Edges → Hard** para usar exclusivamente as cores da paleta. Smooth, a opção inicial, suaviza o contorno de cada marca misturando tinta e papel. Clear paper gera fundo transparente em PNG e WebP. Para preservar as cores exatas, prefira PNG ou WebP sem perdas.
- **C** abre o editor grande de curvas. Selecione Master, Red, Green ou Blue. Clique para criar um ponto ou arraste para mover. Use Insert e Delete para adicionar ou remover. Os controles Input e Output permitem ajustes precisos. R em Input ou Output restaura a curva do canal. Um novo preset de luz substitui os ajustes anteriores.

## Exportar

Em **E → Format**, use as setas ou abra a lista. Escolha a escala e pressione **Ctrl+S** para escolher o destino na janela do Windows. O app sugere um nome novo e protege arquivos existentes.

- PNG e WebP preservam transparência. JPEG usa fundo branco.
- Para vídeo, MP4, MOV e MKV processam o filme inteiro em H.264. Os formatos com “frame” salvam apenas o quadro pausado.
- A prévia é silenciosa. Audio ligado inclui a primeira faixa de áudio em AAC quando disponível. CRF menor preserva mais detalhe e aumenta o arquivo.
- A prévia usa resolução de origem. A exportação 2x ou 4x redesenha as formas. O limite de saída é de 100 megapixels. Vídeos com dimensões ímpares recebem uma borda para completar pixels pares. Vídeos de taxa variável são convertidos à taxa média constante. Imagens animadas abrem como quadro estático.
- Aguarde a confirmação antes de sair. Q cancela exportações pendentes.

## Projeto

O aplicativo Windows em Rust usa Ratatui e Crossterm para emitir sequências ANSI diretamente para o terminal VT100 embutido. A janela apresenta as células de texto e a imagem no mesmo processo. O processamento paralelo na CPU usa Rayon e compartilha a mesma renderização entre a prévia e a exportação. A prévia pode pular quadros atrasados, especialmente com vídeos grandes ou três canais independentes. A exportação processa a sequência inteira.

O FFmpeg e o FFprobe são necessários para vídeo. O aplicativo os procura junto ao executável, em `C:\ffmpeg\bin` ou no PATH. Os presets originais são incluídos ao compilar. P salva um visual em `%APPDATA%\VibeDither\V2-look.json`. L aceita os visuais 2.0 e 2.1. Ao importar uma paleta antiga, as cores são distribuídas em caixas fixas, com limite de 16, sem carregar as posições do gradiente.

### Compilação e testes

Com o aplicativo fechado, execute no PowerShell dentro de `v2`.

```powershell
cargo build --locked --release
Copy-Item -LiteralPath .\target\release\vibedither.exe -Destination '..\Vibe Dither V2.exe'
cargo clippy --locked --release --all-targets -- -D warnings
cargo test --locked --release
$env:VD_MOVIE = '../examples/720pCity 2.mp4'
cargo test --locked --release -- --include-ignored --test-threads=1
```

O teste de reprodução precisa de um vídeo local. Para renderização em lote, use `--render`, a entrada, a saída e o nome do método ou caminho do visual salvo.


