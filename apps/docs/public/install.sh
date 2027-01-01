#!/bin/sh
# Installs Cairn on Linux and macOS. Nothing here needs administrator rights.
#
#   curl -fsSL https://cunilab.github.io/cairn-memory/install.sh | sh
#
# From the docs it brings the newest version and starts the server with `cairn up`, or updates it. Options of
# `cairn up` go behind `sh -s --`. A server of Cairn serves the same script with its own version and address in
# it: then it connects this computer to that server.

set -eu

say() { printf '%s\n' "$*"; }
stop() { printf 'cairn: %s\n' "$*" >&2; exit 1; }

# One function, called in the last line: a download that broke off runs nothing.
install_cairn() {
  server=''
  version=''

  releases=https://github.com/cunilab/cairn-memory/releases
  # Only for tests, and only this computer: nobody can send the download somewhere else.
  case "${CAIRN_RELEASES:-}" in
    http://127.0.0.1:*) releases=$CAIRN_RELEASES ;;
  esac

  command -v curl >/dev/null 2>&1 || stop "curl is missing"
  target=$(target_of_this_computer)
  asset=cairn-$target

  if [ -z "$version" ]; then
    # GitHub leads /latest to /tag/v0.2.0.
    page=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$releases/latest") ||
      stop "can't reach $releases. Nothing was installed"
    version=${page##*/tag/}
  fi
  case "$version" in
    v[0-9]*.[0-9]*.[0-9]*) ;;
    *) stop "no version found at $releases. Nothing was installed" ;;
  esac

  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  trap 'exit 1' HUP INT TERM
  for file in "$asset" SHA256SUMS; do
    curl -fsSL -o "$work/$file" "$releases/download/$version/$file" ||
      stop "can't load $file of $version. Nothing was installed"
  done
  wanted=$(awk -v name="$asset" '$2 == name || $2 == "*" name { print $1; exit }' "$work/SHA256SUMS")
  [ -n "$wanted" ] && [ "$(sum_of "$work/$asset")" = "$wanted" ] ||
    stop "the checksum is wrong. Nothing was installed"
  say "Checksum matches"

  chmod 755 "$work/$asset"
  [ "$("$work/$asset" --version 2>/dev/null)" = "cairn ${version#v}" ] ||
    stop "this cairn doesn't run here. Nothing was installed"

  place=$(place_of_cairn)
  mkdir -p "$(dirname "$place")"
  # Beside its place first, so that the old one is replaced in one step.
  cp "$work/$asset" "$place.new"
  chmod 755 "$place.new"
  mv -f "$place.new" "$place"
  put_on_path "$(dirname "$place")"

  # The script itself comes through stdin. A password or a token comes from the person.
  if [ -n "$server" ]; then
    if (: </dev/tty) 2>/dev/null; then
      "$place" setup "$server" --agent --all --yes </dev/tty
    elif ! "$place" setup "$server" --agent --all --yes </dev/null; then
      say "Installed: $place"
      say "To connect, run this in a terminal and paste the token of the page Devices:"
      say "$place setup $server --agent --all --yes"
      exit 1
    fi
  elif (: </dev/tty) 2>/dev/null; then
    "$place" up "$@" </dev/tty
  else
    "$place" up "$@" </dev/null
  fi
}

target_of_this_computer() {
  cpu=$(uname -m)
  case "$(uname -s)" in
    Darwin)
      # A terminal in Rosetta says x86_64 on Apple silicon.
      if [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then cpu=arm64; fi
      case "$cpu" in
        arm64) say aarch64-apple-darwin ;;
        x86_64) say x86_64-apple-darwin ;;
        *) stop "there is no Cairn for a Mac with $cpu" ;;
      esac
      ;;
    Linux)
      case "$cpu" in
        x86_64 | amd64) say x86_64-unknown-linux-musl ;;
        aarch64 | arm64) say aarch64-unknown-linux-musl ;;
        *) stop "there is no Cairn for Linux on $cpu" ;;
      esac
      ;;
    MINGW* | MSYS* | CYGWIN*) stop "on Windows, paste the line for PowerShell" ;;
    *) stop "there is no Cairn for $(uname -s)" ;;
  esac
}

sum_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1"
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1"
  else
    openssl dgst -sha256 -r "$1"
  fi | awk '{ print $1 }'
}

# Where a cairn is already, when this user may replace it. Else ~/.local/bin.
place_of_cairn() {
  found=$(command -v cairn 2>/dev/null || true)
  case "$found" in
    /*)
      if [ ! -L "$found" ] && [ -w "$found" ] && [ -w "$(dirname "$found")" ]; then
        say "$found"
        return
      fi
      ;;
  esac
  say "$HOME/.local/bin/cairn"
}

# New terminals find it. `cairn uninstall` takes the lines away that end with `# cairn`.
put_on_path() {
  case ":$PATH:" in
    *":$1:"*) return ;;
  esac
  line="export PATH=\"$1:\$PATH\" # cairn"
  case "${SHELL:-}" in
    */zsh) profiles=${ZDOTDIR:-$HOME}/.zshrc ;;
    */bash)
      profiles=$HOME/.bashrc
      # Terminals on macOS are login shells.
      if [ "$(uname -s)" = Darwin ]; then profiles=$HOME/.bash_profile; fi
      ;;
    */fish)
      profiles=${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/cairn.fish
      line="fish_add_path \"$1\" # cairn"
      ;;
    *) profiles=$HOME/.profile ;;
  esac
  if ! grep -qsF "$line" "$profiles"; then
    mkdir -p "$(dirname "$profiles")"
    # A file without a last newline would swallow the line.
    if [ -s "$profiles" ] && [ -n "$(tail -c 1 "$profiles")" ]; then printf '\n' >>"$profiles"; fi
    printf '%s\n' "$line" >>"$profiles"
  fi
  say "New terminals find the command cairn"
}

install_cairn "$@"
