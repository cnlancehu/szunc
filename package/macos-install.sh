#!/bin/sh
set -eu

VERSION='__VERSION__'
BASE="https://git.lance.hk/Lance/szunc-releases/releases/download/$VERSION"
INSTALL_DIR="$HOME/Applications"

[ "$(uname -s)" = Darwin ] || { echo '此安装脚本仅适用于 macOS' >&2; exit 1; }
# Detect Apple Silicon even when the shell runs under Rosetta.
if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
    ASSET=szunc-macos-apple-silicon.zip
else
    arch=$(uname -m)
    case "$arch" in
        x86_64) ASSET=szunc-macos-intel.zip ;;
        arm64) ASSET=szunc-macos-apple-silicon.zip ;;
        *) printf '不支持的处理器架构：%s\n' "$arch" >&2; exit 1 ;;
    esac
fi

mkdir -p "$INSTALL_DIR"
APP="$INSTALL_DIR/SZUNC.app"
if [ -e "$APP" ] || [ -L "$APP" ]; then
    printf 'SZUNC 已安装到 %s\n请使用应用内更新，或移除后重新安装\n' "$APP" >&2
    exit 1
fi

TMP=$(mktemp -d "$INSTALL_DIR/.szunc-install.XXXXXXXX")
trap 'rm -rf "$TMP"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

printf '正在将 SZUNC %s 安装到 %s\n' "$VERSION" "$INSTALL_DIR"
curl -fL --proto '=https' --proto-redir '=https' "$BASE/$ASSET" -o "$TMP/szunc.zip"
mkdir "$TMP/extracted"
ditto -x -k "$TMP/szunc.zip" "$TMP/extracted"
BUNDLE="$TMP/extracted/SZU Net Client.app"
[ -f "$BUNDLE/Contents/Info.plist" ] || { echo '应用压缩包不完整。' >&2; exit 1; }
mv "$BUNDLE" "$APP"
printf '已安装到 %s\n' "$APP"
open "$APP" >/dev/null 2>&1 || true
