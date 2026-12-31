<div align="center">

# karamba-rs

**Os widgets do SuperKaramba de volta, no Wayland e no X11.**

Monitores de sistema e docks com os temas `.theme` de sempre, em Rust, leve e sem Qt/GTK

![Rust](https://img.shields.io/badge/Rust-2024-4C566A?logo=rust&logoColor=white&labelColor=2E3440)
![Wayland](https://img.shields.io/badge/Wayland-layer--shell-4C566A?logo=wayland&logoColor=white&labelColor=2E3440)
![X11](https://img.shields.io/badge/X11-XFCE%20%C2%B7%20MATE-4C566A?logo=xdotorg&logoColor=white&labelColor=2E3440)
![Debian](https://img.shields.io/badge/pacote-.deb-4C566A?logo=debian&logoColor=white&labelColor=2E3440)
[![Licença](https://img.shields.io/badge/Licen%C3%A7a-GPL--2.0--ou--posterior-4C566A?labelColor=2E3440)](LICENSE)

[Telas](#telas) · [A dock](#a-dock) · [Monitor lateral](#monitor-lateral) · [Configuração](#configuração) · [Compilar](#compilar-arch-linux) · [Executar](#executar) · [Compatibilidade](#compatibilidade-com-o-formato-theme)

</div>

![Área de trabalho com o monitor lateral e a dock](docs/imagens/area-de-trabalho.webp)

Reimplementação do **SuperKaramba** (KDE 3/4) em Rust. Lê os mesmos arquivos `.theme` /
`.skz` do original e desenha cada widget numa superfície `wlr-layer-shell` (Wayland) ou
numa janela dock (X11: XFCE, MATE, LXQt, Openbox...), com transparência real.

- Binário único (~3,5 MB), uma thread de eventos, ~15 MB de RSS com os dois temas de
  exemplo (monitor lateral e dock) rodando juntos.
- Atualização guiada pelos `interval` dos sensores (timers alinhados entre si) e
  redesenho só quando algum valor muda.
- Hot-reload ao salvar o tema; `SIGHUP` recarrega; `SIGINT`/`SIGTERM` encerram limpo
  (processos de sensores `program` são finalizados).
- Menus e lista de aplicativos próprios, desenhados pelo karamba-rs, em português por
  padrão.

## Telas

| | |
| --- | --- |
| ![Dock com o ícone do Firefox aumentado e o rótulo acima](docs/imagens/dock-zoom.webp) Aumento dos ícones ao passar o mouse | ![Menu da dock aberto sobre o ícone do Firefox](docs/imagens/menu.webp) Menu da dock (botão direito) |
| ![Lista de aplicativos filtrada pela busca "any"](docs/imagens/adicionar.webp) Adicionar aplicativo, com busca | ![Monitor lateral no layout do Kurumin: sistema, CPU, memória, disco, rede, tempo ligado, hora, desligar e ajuda](docs/imagens/lateral.webp) Monitor lateral (`kurumin_classic`) |

## A dock

O tema `examples/kurumin_dock.theme` é uma dock de aplicativos centralizada na borda de
baixo. Tudo se ajusta pelo botão direito, sem editar arquivos:

| No menu | O que faz |
| --- | --- |
| **Adicionar aplicativo…** | lista todos os aplicativos instalados, por categoria; digite para buscar, ↑/↓ escolhe, Enter adiciona |
| **Remover da dock** | remove o ícone clicado; o item fica vermelho e pede um segundo clique |
| **Mover para a esquerda/direita** | muda a ordem dos ícones |
| **Dock transparente** | esmaece o painel até sumir e deixa só os ícones |
| **Ocultar automaticamente** | a dock desce para fora da tela após ~1 s sem uso e volta ao levar o mouse até a borda |
| **Ocultar sob janelas** | *intellihide*, como no Ubuntu: só se esconde enquanto uma janela a cobre |
| **Tamanho dos ícones** | de 24 a 96 px, com − e +, sem fechar o menu |
| **Distância da borda** | sobe (+) ou desce (−) a dock de 2 em 2 px, por exemplo para afastá-la de um painel; fica em `dockOffset=` no `.rc`, que também pode ser editado à mão |
| **Recarregar dock** / **Fechar dock** | relê o tema / fecha a dock (pede um segundo clique) |

As escolhas ficam em `~/.config/karamba-rs/`: a lista de aplicativos em
`kurumin_dock.dock` e as opções em `kurumin_dock.rc`. Detalhes de cada opção estão em
[Docks](#docks-barra-central).

## Monitor lateral

O tema `examples/kurumin_classic.theme` refaz o monitor do Kurumin Linux no canto
superior direito, atrás das janelas (como a área de trabalho). De cima para baixo:

| Bloco | Mostra | Ao clicar |
| --- | --- | --- |
| Sistema | nome e versão (`/usr/lib/curumim/versao`; fora do Curumim, o `NAME` de `/etc/os-release`), kernel, núcleos e MHz | — |
| CPU | uso em % e gráfico | btop num terminal (no Curumim, só o processador) |
| Memória | usado / total em MB e barra | btop num terminal (no Curumim, só a memória) |
| Disco | tamanho e espaço livre de `/`, com barra | gerenciador de arquivos (no Curumim, leitura e gravação no btop) |
| Rede | IP, velocidade ↓/↑ e total recebido/enviado (in/out) | `nm-connection-editor` (no Curumim, o tráfego no btop) |
| Ligado há | tempo desde o boot | — |
| Hora/data | relógio e data | `curumim-calendario` |
| Desligar / Reiniciar | — | `curumim-sair` (menu que pergunta antes) |
| Dúvidas / manual | — | `curumim-manual` |

Os ícones vêm do tema de ícones do sistema (Papirus no Curumim) e a fonte é a Inter;
sem elas, o fontconfig e o tema de ícones escolhem substitutos. Os blocos clicáveis
ganham um fundo claro ao passar o mouse.

## Configuração

### Arquivos

| Arquivo | Conteúdo | Quem escreve |
| --- | --- | --- |
| `/usr/share/karamba-rs/themes/*.theme` | temas instalados pelo pacote | o pacote |
| `~/.local/share/karamba-rs/themes/*.theme` | temas do usuário; um tema aqui tem prioridade sobre o de mesmo nome em `/usr/share` | você |
| `~/.config/karamba-rs/<tema>.rc` | opções escolhidas no menu e posição salva | o menu (pode editar à mão) |
| `~/.config/karamba-rs/<tema>.dock` | lista de aplicativos da dock, um ID de `.desktop` por linha | o menu (pode editar à mão) |

Apagar o `.rc` ou o `.dock` volta ao que o tema define. O tema é relido sozinho ao ser
salvo; depois de editar o `.rc` ou o `.dock` à mão, use **Recarregar** no menu (ou
`pkill -HUP karamba-rs`).

### Opções do `.rc`

```ini
[internal]
lockedPosition=true
dockTransparent=true
dockIconSize=56
dockOffset=12
dockAutoHide=smart
[theme]
widgetPosX=1600
widgetPosY=40
```

| Chave | Item do menu | Valores |
| --- | --- | --- |
| `lockedPosition` | Posição travada | `true` / `false` (widgets que podem ser arrastados) |
| `dockTransparent` | Dock transparente | `true` / `false` (padrão do tema: `TRANSPARENT=` na linha `DOCK`) |
| `dockIconSize` | Tamanho dos ícones | 24 a 96 (px) |
| `dockOffset` | Distância da borda | px; positivo sobe, negativo desce |
| `dockAutoHide` | Ocultar automaticamente / sob janelas | `true` / `smart` |
| `widgetPosX`, `widgetPosY` | arrastar o widget | canto superior esquerdo, relativo ao monitor |

Só aparecem as chaves que você mudou; as outras seguem o tema. Não use comentários
na mesma linha de um valor.

### Posição da dock e painéis

A dock fica centralizada na borda de baixo e reserva essa faixa da tela, então janelas
maximizadas param acima dela. Um painel na mesma borda (barra de tarefas da Waybar,
xfce4-panel, mate-panel) também reserva espaço:

- **Wayland:** se o painel estiver na camada `top` (`"layer": "top"` na Waybar, o padrão
  do Curumim), o compositor reserva o espaço dele primeiro e a dock fica sempre logo
  acima. Se os dois estiverem na mesma camada, quem fica embaixo depende de quem abriu
  primeiro; coloque o painel em `top` ou inicie a dock depois dele.
- **X11:** a dock é posicionada pela borda do monitor, sem contar painéis; use a
  distância abaixo para subi-la acima do painel.

Para o ajuste fino, use **Distância da borda** no menu da dock: cada clique em + sobe
2 px e − desce 2 px, até encostar no que estiver embaixo. A dock se move na hora, então
é só clicar até ela ficar onde você quer. O valor fica em `dockOffset=` no `.rc`; para
copiar a mesma posição para outra máquina, basta copiar essa linha.

### Mudar o que cada bloco abre

Os comandos estão no próprio tema, nas linhas `clickarea`, como o `on-click` da
Waybar. Copie o tema para a pasta do usuário e edite a cópia:

```sh
mkdir -p ~/.local/share/karamba-rs/themes
cp /usr/share/karamba-rs/themes/kurumin_classic.theme ~/.local/share/karamba-rs/themes/
```

Cada bloco tem uma linha assim (aqui, a CPU):

```
clickarea x=-6 y=-5 w=174 h=54 hovercolor=225,238,250,64 hoverradius=10 onclick="x-terminal-emulator -e btop || foot btop || xterm -e top"
```

Troque só o texto de `onclick` — por exemplo `onclick="kitty htop"`. O comando roda
com `sh -c`, então `||` (tente o próximo se falhar), `&&` e variáveis funcionam. Para
um bloco não fazer nada, apague a linha `clickarea` dele; para tirar só o destaque,
apague `hovercolor=… hoverradius=…`. Ao salvar, o monitor recarrega sozinho. Para
aspas dentro do comando, use `%quote`.

A dock não tem `onclick`: cada ícone abre o `Exec` do `.desktop` do aplicativo.

### Iniciar com a sessão

O karamba-rs abre vários temas no mesmo processo:

```sh
karamba-rs kurumin_classic kurumin_dock
```

| Ambiente | Onde colocar |
| --- | --- |
| labwc (Curumim) | `~/.config/labwc/autostart`: `karamba-rs --layer bottom --no-reserve kurumin_classic kurumin_dock &` |
| niri | `~/.config/niri/config.kdl`: `spawn-at-startup "karamba-rs" "kurumin_classic" "kurumin_dock"` |
| sway | `~/.config/sway/config`: `exec karamba-rs kurumin_classic kurumin_dock` |
| XFCE, MATE, LXQt | um `.desktop` em `~/.config/autostart/` com `Exec=karamba-rs kurumin_classic kurumin_dock` |

## Compilar (Arch Linux)

```sh
sudo pacman -S --needed rust fontconfig     # rust >= 1.86
cargo build --release
cargo test
```

O binário fica em `target/release/karamba-rs`. Não há dependência de `libwayland` nem de
`libX11`/`libxcb` (os dois clientes são Rust puro). Em tempo de execução são usados o
`fc-match` (fontconfig), para resolver nomes de fonte, e a `libxkbcommon`, para ler o
teclado no Wayland (a busca da lista de aplicativos).

### Pacote .deb

```sh
cargo install cargo-deb
cargo deb            # gera target/debian/karamba-rs_<versão>_amd64.deb
```

O pacote instala `/usr/bin/karamba-rs` e os temas de exemplo em
`/usr/share/karamba-rs/themes/`, e depende de `fontconfig` e `libxkbcommon0`.

## Executar

```sh
./target/release/karamba-rs examples/kurumin_classic.theme
./target/release/karamba-rs kurumin_classic            # pelo nome, no caminho de busca
./target/release/karamba-rs --list-themes
./target/release/karamba-rs --snapshot /tmp/w.png tema.theme   # renderiza sem compositor
```

| Opção | Efeito |
|---|---|
| `-t, --theme <TEMA>` | tema adicional (vários widgets no mesmo processo) |
| `--backend auto\|wayland\|x11` | `auto` (padrão): Wayland se houver `WAYLAND_DISPLAY` e layer-shell, senão X11 |
| `--locked` / `--unlocked` | força o widget fixo / arrastável, ignorando `LOCKED` |
| `--lang pt\|en\|auto` | idioma dos menus (padrão `pt`; `auto` segue o `LANG`) |
| `--layer background\|bottom\|top\|overlay` | camada do layer-shell (padrão `bottom`; `top` se o tema tem `ONTOP`); no X11 `background`/`bottom` = abaixo das janelas, `top`/`overlay` = acima |
| `--center` | centraliza o widget na borda (docks antigas feitas para 1024x768) |
| `--no-reserve` | janelas maximizadas cobrem a dock em vez de parar acima dela (o mesmo que `RESERVE=false` na linha `KARAMBA`) |
| `--output <NOME>` | monitor (ex.: `HDMI-A-1`, `eDP-1`; no X11, o nome do monitor RandR) |
| `--click-through` | todos os cliques passam para a área de trabalho |
| `--no-watch` | desliga o hot-reload |

Temas são procurados em `$XDG_DATA_HOME/karamba-rs/themes`
(`~/.local/share/karamba-rs/themes`), em `<XDG_DATA_DIRS>/karamba-rs/themes`
(`/usr/share/...`) e em `~/.superkaramba`.

Widgets destravados são arrastados com o botão esquerdo; a posição fica em
`~/.config/karamba-rs/<tema>.rc` (mesmas chaves `widgetPosX/widgetPosY` do
`~/.superkaramba/*.rc`) e tem prioridade sobre o `x`/`y` do tema, como no original.
Apague o arquivo para voltar à posição do tema.

O botão direito abre o menu do original: **Atualizar** (lê todos os sensores agora),
**Posição travada** (salva como `[internal] lockedPosition` no mesmo `.rc`; só aparece em
widgets que podem ser arrastados, não em barras), **Recarregar tema** e **Fechar este
tema** (o programa termina com o último tema). Nas docks eles se chamam **Recarregar
dock** e **Fechar dock**. Os itens agem ao soltar o botão, como nos menus do Qt e do GTK;
um clique fora do menu, inclusive na própria dock, só fecha o menu. "Configurar tema" (opções criadas por scripts Python) e "Para a área de trabalho"
não existem aqui. `--locked`/`--unlocked` têm prioridade sobre o valor salvo. No Wayland
o menu é um `xdg_popup` da superfície do widget; no X11, uma janela própria com o
ponteiro capturado.

### Docks (barra central)

Temas de dock do SuperKaramba usavam `BOTTOMBAR=true` (ou `TOPBAR`) e um `x` absoluto
calculado para a resolução do autor. No karamba-rs:

- `BOTTOMBAR`/`TOPBAR`/`LEFTBAR`/`RIGHTBAR` reservam a faixa da tela (zona exclusiva do
  layer-shell): janelas maximizadas param acima da dock.
- `CENTER=true` na linha `KARAMBA` (extensão, ignorada pelo original) ou `--center` na
  linha de comando centraliza a dock na borda em qualquer resolução.
- `ONTOP=true` coloca a dock na camada `top`, acima das janelas.
- Os lançadores clássicos são `IMAGE` + `CLICKAREA onclick="..."`, como nos temas originais.
- Extensão `DOCK`: a dock mostra **aplicativos instalados**, com os ícones do tema de
  ícones da área de trabalho (GTK `gtk-icon-theme-name`, senão o `icon-theme` do GNOME,
  seus `Inherits`, `hicolor` e `pixmaps`; PNG ou SVG). Os aplicativos vêm dos arquivos
  `.desktop` (`~/.local/share/applications`, `XDG_DATA_DIRS`, Flatpak), respeitando
  `NoDisplay`, `Hidden`, `TryExec`, `OnlyShowIn`/`NotShowIn`, `Name[pt_BR]` e
  `Terminal=true`.

  ```
  dock x=10 y=84 iconsize=64 spacing=12 zoom=1.5 panel=true panelcolor=24,25,33,215 panelradius=18
  dockapp ids="org.gnome.Nautilus thunar caja-browser nemo pcmanfm"
  dockapp ids="firefox chromium google-chrome"
  ```

  `PANEL=true` desenha um painel arredondado translúcido atrás dos ícones (como a dock
  do Noctalia; `PANELCOLOR`, `PANELRADIUS`, `PANELPAD`); `SHELF`/`SHELFY` estica uma
  imagem como faixa, no estilo das docks antigas. Cada `DOCKAPP` vira um ícone: o primeiro candidato instalado (ID do `.desktop`, com ou
  sem a extensão, ou o nome do programa). Slots sem nenhum candidato somem e a largura
  da dock acompanha a quantidade de ícones.
- Editar a dock pelo botão direito: **Adicionar aplicativo…** abre a lista de todos os
  aplicativos instalados por categoria (roda do mouse rola; digite para buscar pelo nome,
  ↑/↓ escolhe, Enter adiciona, Esc limpa a busca/fecha), e sobre um ícone: **Remover** (o item fica vermelho pedindo um segundo clique),
  **Mover para a esquerda/direita**. A lista fica em `~/.config/karamba-rs/<tema>.dock`
  (um ID por linha, editável à mão) e substitui os `DOCKAPP`; apague o arquivo para
  voltar à lista do tema. **Dock transparente** esmaece o painel/faixa até sumir e deixa só os
  ícones (salvo como `dockTransparent` em `<tema>.rc`). **Tamanho dos ícones** (24–96 px)
  muda com −/+ sem fechar o menu (`dockIconSize`); a ampliação vem do `ZOOM` do tema.
  **Ocultar automaticamente** desce a dock para fora da tela após ~1 s
  sem uso (fica só um traço na borda) e ela volta ao levar o mouse até a borda; com isso
  as janelas usam a tela inteira (`dockAutoHide=true`). **Ocultar sob janelas**
  (*intellihide*, como no Ubuntu) só a esconde enquanto uma janela a cobre
  (`dockAutoHide=smart`): no X11 pela posição de cada janela da área de trabalho atual;
  no niri, pelo canal de eventos dele (`$NIRI_SOCKET`), qualquer janela lado a lado da
  área de trabalho visível conta (o niri não informa onde elas estão) e as flutuantes
  contam quando estão sobre a dock. Em outros compositores Wayland vale como ocultar
  automaticamente. **Fechar dock** também pede um segundo clique.
- `ZOOM=1.8` no `IMAGE` (extensão) liga o aumento estilo Mac OS X ao passar o mouse:
  o ícone sob o ponteiro chega a 1,8x, os vizinhos crescem menos e se afastam, e
  tudo volta suavemente ao sair. `W`/`H` dão o tamanho em repouso (use imagens maiores,
  ex. 128x128, para ficarem nítidas aumentadas) e `TOOLTIP="..."` mostra um rótulo
  acima do ícone aumentado, na fonte do `DEFAULTFONT`. A `CLICKAREA` centrada num ícone
  acompanha o ícone aumentado. O espaço acima dos ícones fica livre para o aumento e
  não é reservado na tela (a zona exclusiva/strut cobre só a faixa dos ícones).

```sh
./target/release/karamba-rs examples/kurumin_dock.theme
./target/release/karamba-rs --center minha_dock_antiga.theme
```

No original, o zoom das docks era feito por scripts Python; aqui ele é nativo (o
algoritmo é o da dock do [Noctalia](https://github.com/noctalia-dev/noctalia), MIT:
queda em cosseno², aqui ao longo de 2,3 ícones para uma onda mais suave, afastamento
simétrico dos vizinhos e suavização independente da taxa de quadros). Lista de tarefas e bandeja do sistema
continuam sem suporte.

### Wayland

Precisa de `zwlr_layer_shell_v1`: niri, sway, Hyprland, KDE Plasma (KWin), labwc,
Wayfire, river, COSMIC. GNOME (Mutter) não implementa esse protocolo; nele o modo `auto`
usa X11 pelo XWayland.

### X11 (XFCE, MATE, LXQt, Openbox, Fluxbox, GNOME/KDE no Xorg)

Cada widget é uma janela do tipo dock com as mesmas dicas que o SuperKaramba usava
(`NET::Dock` + `NET::KeepBelow`): `_NET_WM_WINDOW_TYPE_DOCK`, `_NET_WM_STATE_BELOW`
(ou `_ABOVE` com `ONTOP`), em todas as áreas de trabalho, fora da barra de tarefas e do
paginador, sem foco de teclado. Barras (`BOTTOMBAR` etc.) publicam
`_NET_WM_STRUT_PARTIAL` no monitor onde estão. Testado com xfwm4 e marco, com e sem
compositor.

- Com compositor (xfwm4, marco, picom, KWin): visual ARGB de 32 bits, transparência real.
- Sem compositor: o fundo da área de trabalho (`_XROOTPMAP_ID`, publicado por xfdesktop,
  caja, feh, nitrogen, hsetroot...) é copiado sob o widget — a pseudo-transparência do
  SuperKaramba original — e a janela é recortada (SHAPE) nos pixels desenhados, então
  o que está por baixo aparece nas partes totalmente transparentes. Enquanto o mouse
  está sobre uma dock com zoom, o espaço acima dos ícones mostra o fundo da área de
  trabalho. Sem fundo publicado, as partes semitransparentes ficam sobre preto.
- O compositor é detectado na inicialização; ao ligar/desligar o compositor, reinicie o
  karamba-rs.
- Como no original, o widget inteiro recebe cliques (inclusive o botão direito do menu);
  `--click-through` deixa todos passarem para a área de trabalho.

## Compatibilidade com o formato `.theme`

Propriedades são lidas como no `LineParser` original (busca por regex na linha
inteira, sem diferenciar maiúsculas, `%quote`, continuação com `\`), inclusive as
esquisitices — por exemplo `value=""` exibe `""`.

| Elemento | Estado |
|---|---|
| `KARAMBA` x y w h locked interval tempunit right left top bottom ontop | ✓ |
| `topbar` `bottombar` `leftbar` `rightbar` | ✓ zona exclusiva (Wayland) / `_NET_WM_STRUT_PARTIAL` (X11) |
| `center` (extensão) | ✓ centraliza na borda (docks) |
| `reserve` (extensão) | ✓ `false`: barras não reservam a faixa da tela |
| `managed`, `onalldesktops` | widgets ficam sempre em todas as áreas de trabalho; `managed` é ignorado |
| `DEFAULTFONT`, `TEXT` (fonte, `fontsize` em pixels, cor, `align`, `shadow`, `bgcolor`) | ✓ |
| `IMAGE` (PNG/JPEG, caminho vindo de sensor, `pathroll`/`xroll`/`yroll`, `tooltip`) | ✓ — o tooltip aparece após 700 ms e fica dentro da área do widget |
| `IMAGE zoom= w= h= tooltip=` (extensão) | ✓ aumento estilo Mac ao passar o mouse |
| `IMAGE icon= iconsize=` (extensão) | ✓ ícone do tema de ícones do sistema (PNG/SVG), no lugar de `path` |
| `DOCK`, `DOCKAPP` (extensão) | ✓ dock de aplicativos instalados, editável pelo menu |
| `BAR` (imagem ladrilhada, `vertical`, animação de 1 px a cada 5 ms) | ✓ + extensão `color=` sem `path` |
| `GRAPH` (`points`, `min`, `max`, `plot`, `scroll`, `color`, `fillcolor`) | ✓ |
| `CLICKAREA` (`onclick`, `%v`, `%named:`, `preview`) | ✓ |
| `CLICKAREA hovercolor= hoverradius=` (extensão) | ✓ fundo arredondado ao passar o mouse, atrás dos outros elementos (como na Waybar) |
| `<GROUP>`, `THEME path=`, `SENSOR=PROGRAM` nomeado | ✓ |
| `RICHTEXT` | texto simples (tags removidas) |
| `INPUT`, `CLICKMAP`, scripts Python/Kross, `.mo` de tradução | não suportados |

| Sensor | Tokens | Fonte |
|---|---|---|
| `cpu` (`cpu=n`) | `%load %v %user %nice %system %idle %suload` | `/proc/stat` |
| `memory` | `%um %umb %fm %fmb %tm %us %fs %ts` | `/proc/meminfo` |
| `disk` (`mountpoint=`) | `%u %uk %ukb %ug %up %f %fk %fkb %fg %fp %t %tk %tkb %tg` | `statvfs` |
| `network` (`device=a\|b`, `decimals=`) | `%in %inkb %out %outkb %dev %ip` | `/proc/net/dev` |
| `time` | formato `QDateTime` (`hh:mm`, `dddd`, `MMMM`, `AP`, `'texto'`) | relógio local |
| `uptime` | `%d %H %M %S %h %m %s` | `/proc/uptime` |
| `sensor` (lm-sensors, `type=`) | `%v` | `/sys/class/hwmon` |
| `program` (`program=`, `programname=`, `line=`) | `%1`…`%99`, `%echo` | `sh -c` no diretório do tema |
| `textfile` (`path=`, `line=`, `rdf=`) | — | arquivo |
| `kernel`, `hostname` (extensões) | `%s %n %r %v %m` (campos do `uname`) | `uname(2)` |

Diferenças deliberadas em relação ao original:

- `disk` usa `statvfs` em vez de executar `df`; `sensor` lê `hwmon` em vez de executar `sensors`.
- `network` sem `device` usa a interface da rota padrão (o original usava `eth1|eth0`).
- `program` roda no diretório do tema; `textfile` funciona (no KDE 4 ele nunca atualizava o meter).
- Nomes de dia/mês do `time` seguem `LC_ALL`/`LC_TIME`/`LANG` (português ou inglês).
- Além do menu, recarregar é automático ao salvar o tema ou via `SIGHUP`.

## Estrutura

```
src/
  main.rs            CLI, --snapshot
  theme/             lineparser.rs (porte do LineParser), parser.rs (parseConfig/setSensor),
                     ast.rs, zip.rs (.skz), mod.rs (carga e caminhos de busca)
  sensors/           cpu, memory, disk, network, time (+uptime), hwmon, program (+textfile)
  widget.rs          estado em tempo de execução: meters, sensores, %named, cliques, animação
  render/            tiny-skia + ab_glyph (texto), imagens PNG/JPEG
  app.rs             laço de eventos comum: timers, sensores program, hot-reload, sinais, redesenho
  zoom.rs            aumento dos ícones da dock (porte do algoritmo da dock do Noctalia)
  apps.rs, icons.rs  aplicativos instalados (.desktop) e tema de ícones (PNG/SVG via resvg)
  dock.rs, picker.rs DOCK: escolha dos aplicativos, lista "Adicionar aplicativo…"
  menu.rs            menu do botão direito
  wayland/           layer-shell, wl_shm, ponteiro, teclado, arrasto;
                     niri.rs: janelas do niri (IPC) para "Ocultar sob janelas"
  x11/               janelas dock (x11rb), struts, ARGB ou pseudo-transparência, SHAPE
  position.rs        posição salva (~/.config/karamba-rs/<tema>.rc)
  watch.rs           inotify para hot-reload
examples/kurumin_classic.theme   monitor lateral no layout do Kurumin original
examples/kurumin_dock.theme      dock central inferior de aplicativos instalados
docs/imagens/                    capturas usadas neste README
```

## Licença

GPL-2.0 ou posterior, como o SuperKaramba original. Texto completo em [LICENSE](LICENSE).
