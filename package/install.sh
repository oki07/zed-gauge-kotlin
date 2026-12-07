#!/bin/sh
# Installs Gauge for Kotlin from a prebuilt package, with nothing to build.
# The package is the folder that holds this script:
#
#   install.sh
#   INSTALL.md      how to install the package (package/INSTALL.md)
#   README.md       the extension's manual
#   extension/      the extension as Zed's extension builder makes it:
#                   extension.toml, extension.wasm, grammars/*.wasm, ...
#   helper/macos/gauge-kotlin-helper           macOS, Apple silicon and Intel
#   helper/linux-x86_64/gauge-kotlin-helper    Linux, statically linked
#   helper/linux-aarch64/gauge-kotlin-helper
#
# The extension goes where Zed keeps the extensions it installs,
# <data>/extensions/installed/gauge-kotlin, in place of one installed
# before. <data> is Zed's data folder: ~/Library/Application Support/Zed on
# macOS, $XDG_DATA_HOME/zed (~/.local/share/zed) on Linux, or the folder
# given with --user-data-dir, which Zed's option of that name takes.
#
# The helper for this system goes into ~/.local/bin, in place of one there
# before. Zed looks for it on the PATH of your login shell, so the script
# asks that shell which gauge-kotlin-helper it finds, and says what to
# change when it is not this one. On macOS, both lose the quarantine that a
# download gives them.

set -eu

usage="usage: sh install.sh [--user-data-dir <folder>]"
case $# in
  0) data= ;;
  2) if [ "$1" != --user-data-dir ] || [ -z "$2" ]; then echo "$usage" >&2; exit 2; fi
     data=$2 ;;
  *) echo "$usage" >&2; exit 2 ;;
esac

package=$(cd "$(dirname "$0")" && pwd)
system=$(uname -s)
case $system/$(uname -m) in
  Darwin/*) platform=macos ;;
  Linux/x86_64 | Linux/amd64) platform=linux-x86_64 ;;
  Linux/aarch64 | Linux/arm64) platform=linux-aarch64 ;;
  *) echo "This package has no helper for $system on $(uname -m)." >&2; exit 1 ;;
esac

if [ -z "$data" ]; then
  if [ "$system" = Darwin ]; then
    data="$HOME/Library/Application Support/Zed"
  else
    case ${XDG_DATA_HOME:-} in
      /*) data="$XDG_DATA_HOME/zed" ;;
      *) data="$HOME/.local/share/zed" ;;
    esac
  fi
fi

id=$(sed -n 's/^id = "\(.*\)"$/\1/p' "$package/extension/extension.toml" 2>/dev/null || true)
helper="$package/helper/$platform/gauge-kotlin-helper"
if [ -z "$id" ] || [ ! -f "$package/extension/extension.wasm" ] || [ ! -f "$helper" ]; then
  echo "$package does not hold the whole package: unzip it again." >&2
  exit 1
fi

unquarantine() {
  if [ "$system" = Darwin ]; then xattr -dr com.apple.quarantine "$1"; fi
}

bin="$HOME/.local/bin"
extensions="$data/extensions"
mkdir -p "$bin" "$extensions/installed" "$extensions/staging"
# Both are copied next to where they go and then moved into place, so that
# neither is ever there half copied, and a helper that runs keeps its file.
new_helper="$bin/.gauge-kotlin-helper.$$"
staging=$(mktemp -d "$extensions/staging/$id.XXXXXX")
trap 'rm -rf "$new_helper" "$staging"' EXIT

cp "$helper" "$new_helper"
chmod 755 "$new_helper"
unquarantine "$new_helper"
if ! version=$("$new_helper" --version); then
  echo "The helper of this package does not run on this system." >&2
  exit 1
fi
cp -R "$package/extension" "$staging/$id"
unquarantine "$staging/$id"

rm -rf "$extensions/installed/$id"
mv "$staging/$id" "$extensions/installed/$id"
mv -f "$new_helper" "$bin/gauge-kotlin-helper"
echo "Installed the extension in $extensions/installed/$id"
echo "Installed $version in $bin"

# What Zed does to find the helper: ask the login shell, interactive, for
# its PATH. The marker keeps out what the shell's startup files print.
found=$(cd "$HOME" && "${SHELL:-/bin/sh}" -l -i -c \
  'printf "\ngauge-kotlin-helper:%s\n" "$(command -v gauge-kotlin-helper)"' \
  </dev/null 2>/dev/null | sed -n 's/^gauge-kotlin-helper://p' | tail -n 1) || true
if [ -z "$found" ]; then
  echo
  echo "Zed looks for the helper on the PATH of your login shell, which lacks $bin."
  line='export PATH="$HOME/.local/bin:$PATH"'
  case ${SHELL:-} in
    */zsh) echo "Add this line to ~/.zshrc:" ;;
    */bash) if [ -f "$HOME/.bash_profile" ]; then echo "Add this line to ~/.bash_profile:"
            else echo "Add this line to ~/.profile:"; fi ;;
    */fish) echo "Run this once in fish:"; line="fish_add_path ~/.local/bin" ;;
    *) echo "Add this line to your login shell's startup file:" ;;
  esac
  echo "  $line"
# The same file, also when the PATH reaches it another way (a link, a
# trailing slash).
elif ! [ "$found" -ef "$bin/gauge-kotlin-helper" ]; then
  echo
  echo "Zed would start $found instead: it comes first on the PATH of your"
  echo "login shell. Remove it, or put $bin before its folder on the PATH."
fi
echo
echo "If Zed is open, quit it and open it again."
