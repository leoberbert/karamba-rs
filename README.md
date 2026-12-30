# karamba-rs

Reimplementação do **SuperKaramba** em Rust para **Wayland**. Lê os mesmos arquivos
`.theme` / `.skz` do original (KDE 3/4) e desenha cada widget numa superfície
`wlr-layer-shell`, com transparência real, sem Qt/GTK e sem X11.

- Binário único (~2 MB), uma thread de eventos, ~8 MB de RSS com o tema de exemplo.
- Atualização guiada pelos `interval` dos sensores (timers alinhados entre si) e
  redesenho só quando algum valor muda.
- Hot-reload ao salvar o tema; `SIGHUP` recarrega; `SIGINT`/`SIGTERM` encerram limpo
  (processos de sensores `program` são finalizados).

## Compilar (Arch Linux)

```sh
sudo pacman -S --needed rust fontconfig     # rust >= 1.86
cargo build --release
cargo test
```

O binário fica em `target/release/karamba-rs`. Não há dependência de `libwayland`
(o cliente Wayland é Rust puro); em tempo de execução só é usado o `fc-match`
(fontconfig) para resolver nomes de fonte.

### Pacote .deb

```sh
cargo install cargo-deb
cargo deb            # gera target/debian/karamba-rs_<versão>_amd64.deb
```

O pacote instala `/usr/bin/karamba-rs` e o tema de exemplo em
`/usr/share/karamba-rs/themes/`, e depende de `fontconfig`.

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
| `--locked` / `--unlocked` | força o widget fixo / arrastável, ignorando `LOCKED` |
| `--layer background\|bottom\|top\|overlay` | camada do layer-shell (padrão `bottom`; `top` se o tema tem `ONTOP`) |
| `--center` | centraliza o widget na borda (docks antigas feitas para 1024x768) |
| `--output <NOME>` | monitor (ex.: `HDMI-A-1`, `eDP-1`) |
| `--click-through` | todos os cliques passam para a área de trabalho |
| `--no-watch` | desliga o hot-reload |

Temas são procurados em `$XDG_DATA_HOME/karamba-rs/themes`
(`~/.local/share/karamba-rs/themes`), em `<XDG_DATA_DIRS>/karamba-rs/themes`
(`/usr/share/...`) e em `~/.superkaramba`.

Widgets destravados são arrastados com o botão esquerdo; a posição fica em
`~/.config/karamba-rs/<tema>.rc` (mesmas chaves `widgetPosX/widgetPosY` do
`~/.superkaramba/*.rc`) e tem prioridade sobre o `x`/`y` do tema, como no original.
Apague o arquivo para voltar à posição do tema.

### Docks (barra central)

Temas de dock do SuperKaramba usavam `BOTTOMBAR=true` (ou `TOPBAR`) e um `x` absoluto
calculado para a resolução do autor. No karamba-rs:

- `BOTTOMBAR`/`TOPBAR`/`LEFTBAR`/`RIGHTBAR` reservam a faixa da tela (zona exclusiva do
  layer-shell): janelas maximizadas param acima da dock.
- `CENTER=true` na linha `KARAMBA` (extensão, ignorada pelo original) ou `--center` na
  linha de comando centraliza a dock na borda em qualquer resolução.
- `ONTOP=true` coloca a dock na camada `top`, acima das janelas.
- Os lançadores são `IMAGE` + `CLICKAREA onclick="..."`, como nos temas originais.

```sh
./target/release/karamba-rs examples/kurumin_dock.theme
./target/release/karamba-rs --center minha_dock_antiga.theme
```

Docks com zoom de ícones, lista de tarefas ou bandeja do sistema dependiam de scripts
Python e não funcionam.

### Compositores

Precisa de `zwlr_layer_shell_v1`: niri, sway, Hyprland, KDE Plasma (KWin), labwc,
Wayfire, river, COSMIC. GNOME (Mutter) não implementa esse protocolo.

## Compatibilidade com o formato `.theme`

Propriedades são lidas como no `LineParser` original (busca por regex na linha
inteira, sem diferenciar maiúsculas, `%quote`, continuação com `\`), inclusive as
esquisitices — por exemplo `value=""` exibe `""`.

| Elemento | Estado |
|---|---|
| `KARAMBA` x y w h locked interval tempunit right left top bottom ontop | ✓ |
| `topbar` `bottombar` `leftbar` `rightbar` | ✓ zona exclusiva do layer-shell |
| `center` (extensão) | ✓ centraliza na borda (docks) |
| `managed`, `onalldesktops` | sem efeito no layer-shell |
| `DEFAULTFONT`, `TEXT` (fonte, `fontsize` em pixels, cor, `align`, `shadow`, `bgcolor`) | ✓ |
| `IMAGE` (PNG/JPEG, caminho vindo de sensor) | ✓ — `pathroll`/`tooltip` não |
| `BAR` (imagem ladrilhada, `vertical`, animação de 1 px a cada 5 ms) | ✓ + extensão `color=` sem `path` |
| `GRAPH` (`points`, `min`, `max`, `plot`, `scroll`, `color`, `fillcolor`) | ✓ |
| `CLICKAREA` (`onclick`, `%v`, `%named:`, `preview`) | ✓ |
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
- Sem menu de contexto: recarregar é automático ou via `SIGHUP`; travar via `--locked`.

## Estrutura

```
src/
  main.rs            CLI, --snapshot
  theme/             lineparser.rs (porte do LineParser), parser.rs (parseConfig/setSensor),
                     ast.rs, zip.rs (.skz), mod.rs (carga e caminhos de busca)
  sensors/           cpu, memory, disk, network, time (+uptime), hwmon, program (+textfile)
  widget.rs          estado em tempo de execução: meters, sensores, %named, cliques, animação
  render/            tiny-skia + ab_glyph (texto), imagens PNG/JPEG
  wayland/           layer-shell, wl_shm, ponteiro, arrasto, posição salva
  watch.rs           inotify para hot-reload
examples/kurumin_classic.theme   monitor lateral de exemplo (+ imagens em kurumin_classic/)
examples/kurumin_dock.theme      dock central inferior com lançadores (+ kurumin_dock/)
```
