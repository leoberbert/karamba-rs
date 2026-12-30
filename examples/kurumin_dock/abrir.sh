#!/bin/sh
# Lançador da Kurumin Dock: abre cada item com o primeiro programa adequado instalado.
# Não depende do xdg-open para pastas, porque em muitos sistemas o tipo
# inode/directory está associado a um terminal (ex.: kitty-open) e não a um
# gerenciador de arquivos. Uso: sh kurumin_dock/abrir.sh <item>

has() { command -v "$1" >/dev/null 2>&1; }

avisar() {
    has notify-send && notify-send "Kurumin Dock" "$1"
    echo "kurumin-dock: $1" >&2
    exit 1
}

# Primeiro gerenciador de arquivos instalado, abrindo $1 (pasta ou URI como trash:///).
pasta() {
    for fm in thunar caja nautilus nemo pcmanfm-qt pcmanfm dolphin cosmic-files spacefm; do
        has "$fm" && exec "$fm" "$1"
    done
    case "$1" in
        /*) exec xdg-open "$1" ;;
    esac
    avisar "nenhum gerenciador de arquivos encontrado"
}

# Roda um programa de texto (htop, nano) num terminal, com a sintaxe de cada um.
no_terminal() {
    for t in xfce4-terminal mate-terminal gnome-terminal konsole kitty foot alacritty wezterm xterm; do
        has "$t" || continue
        case "$t" in
            gnome-terminal) exec "$t" -- "$@" ;;
            kitty | foot) exec "$t" "$@" ;;
            wezterm) exec "$t" start -- "$@" ;;
            *) exec "$t" -e "$@" ;;
        esac
    done
    avisar "nenhum terminal encontrado"
}

primeiro() {
    for p in "$@"; do
        has "$p" && exec "$p"
    done
}

dir_usuario() {
    d=$(xdg-user-dir "$1" 2>/dev/null)
    [ -n "$d" ] && [ -d "$d" ] && [ "$d" != "$HOME" ] && { echo "$d"; return; }
    for n in $2; do
        [ -d "$HOME/$n" ] && { echo "$HOME/$n"; return; }
    done
    echo "$HOME"
}

case "$1" in
    pessoal) pasta "$HOME" ;;
    disco)
        # Ferramentas de disco; sem nenhuma, a raiz do sistema no gerenciador de arquivos.
        primeiro baobab mate-disk-usage-analyzer filelight qdirstat gnome-disks
        pasta /
        ;;
    terminal)
        primeiro x-terminal-emulator xfce4-terminal mate-terminal gnome-terminal konsole \
            kitty foot alacritty wezterm xterm
        avisar "nenhum terminal encontrado"
        ;;
    navegador)
        primeiro x-www-browser firefox firefox-esr chromium google-chrome-stable \
            brave-browser brave vivaldi epiphany falkon
        exec xdg-open https://www.debian.org
        ;;
    editor)
        primeiro mousepad pluma gnome-text-editor gedit kate kwrite featherpad xed leafpad
        no_terminal nano
        ;;
    imagens) pasta "$(dir_usuario PICTURES 'Imagens Pictures')" ;;
    musica)
        primeiro audacious rhythmbox strawberry clementine lollypop elisa amarok
        pasta "$(dir_usuario MUSIC 'Músicas Music')"
        ;;
    monitor)
        primeiro xfce4-taskmanager mate-system-monitor gnome-system-monitor mission-center \
            plasma-systemmonitor lxtask
        has btop && no_terminal btop
        has htop && no_terminal htop
        no_terminal top
        ;;
    configuracoes)
        primeiro xfce4-settings-manager mate-control-center gnome-control-center \
            systemsettings cosmic-settings lxqt-config-center
        avisar "nenhum painel de configurações encontrado"
        ;;
    lixeira) pasta trash:/// ;;
    *) avisar "item desconhecido: $1" ;;
esac
