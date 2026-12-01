#!/bin/sh
set -eu

VERSION='__VERSION__'
BASE="https://git.lance.hk/Lance/szunc-releases/releases/download/$VERSION"
INSTALL_DIR="$HOME/.local/opt/szunc"
APPLICATIONS_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"

[ "$(uname -s)" = Linux ] || { echo '此安装脚本仅适用于 Linux' >&2; exit 1; }
arch=$(uname -m)
case "$arch" in
    x86_64) ASSET=szunc-linux-x64 ;;
    aarch64|arm64) ASSET=szunc-linux-arm64 ;;
    *) printf '不支持的处理器架构：%s\n' "$arch" >&2; exit 1 ;;
esac

mkdir -p "$INSTALL_DIR"
TMP=$(mktemp -d "$INSTALL_DIR/.install.XXXXXXXX")
trap 'rm -rf "$TMP"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

printf '正在将 SZUNC %s 安装到 %s\n' "$VERSION" "$INSTALL_DIR"
answer=y
if ( : </dev/tty ) 2>/dev/null; then
    printf '是否添加应用菜单入口？[Y/n，默认是] '
    read -r answer </dev/tty || answer=y
fi

curl -fL --proto '=https' --proto-redir '=https' "$BASE/$ASSET" -o "$TMP/szunc"
chmod 755 "$TMP/szunc"

case "$answer" in
    ''|[Yy]|[Yy][Ee][Ss]|是)
        icon_entry=
        if curl -fL --proto '=https' --proto-redir '=https' "$BASE/icon.svg" -o "$TMP/icon.svg"; then
            icon_path=$(printf '%s' "$INSTALL_DIR/icon.svg" | sed 's/\\/\\\\/g')
            icon_entry="Icon=$icon_path"
            mv -f "$TMP/icon.svg" "$INSTALL_DIR/icon.svg"
        else
            printf '无法下载菜单图标，将使用默认图标\n' >&2
        fi
        mkdir -p "$APPLICATIONS_DIR"

        exec_path=$(printf '%s' "$INSTALL_DIR/szunc" | sed 's/[\\"`$]/\\&/g; s/%/%%/g; s/\\/\\\\/g')
        cat > "$TMP/szunc.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=SZUNC
Exec="$exec_path"
$icon_entry
Terminal=false
Categories=Network;
DESKTOP
        mv -f "$TMP/szunc" "$INSTALL_DIR/szunc"
        mv -f "$TMP/szunc.desktop" "$APPLICATIONS_DIR/szunc.desktop"
        ;;
    *) mv -f "$TMP/szunc" "$INSTALL_DIR/szunc" ;;
esac

printf '已安装到 %s/szunc\n' "$INSTALL_DIR"
nohup "$INSTALL_DIR/szunc" </dev/null >/dev/null 2>&1 &
