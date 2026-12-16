#!/usr/bin/env bash
# Run inside an isolated X11 session (see the Linux composite action).
set -euo pipefail
export LC_ALL=C
[[ $# == 1 && -x $1 ]] || { echo "Usage: $0 GitHalo-<version>-linux-x86_64.AppImage" >&2; exit 1; }
image=$(realpath -- "$1")
name=$(basename -- "$image")
fixture=$(realpath -- "$(dirname -- "$0")/../src/git/fixtures/sync.bundle")
(cd "$(dirname -- "$image")" && sha256sum --check --strict "$name.sha256")
tmp=$(mktemp -d)
pid=
stop_client() {
  if [[ -n $pid ]]; then
    kill -- "-$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    pid=
  fi
}
# shellcheck disable=SC2317 # Called by the EXIT trap.
cleanup() {
  stop_client
  if [[ -f $tmp/client.log ]]; then cat "$tmp/client.log"; fi
  rm -rf -- "$tmp"
}
trap cleanup EXIT
export HOME="$tmp/home" XDG_RUNTIME_DIR="$tmp/runtime" TMPDIR="$tmp/tmp"
export GITHALO_DB="$HOME/workspace.sqlite3" LIBGL_ALWAYS_SOFTWARE=1
unset WAYLAND_DISPLAY
mkdir -m700 "$HOME" "$XDG_RUNTIME_DIR" "$TMPDIR" "$tmp/path with spaces"
cd "$tmp/path with spaces"
runner=()
if [[ -n ${GITHALO_APPIMAGE_RUNNER:-} ]]; then runner=("$GITHALO_APPIMAGE_RUNNER"); fi
"${runner[@]}" "$image" --appimage-extract >/dev/null
root="$PWD/squashfs-root"
desktop="$root/dev.githalo.app.desktop"
desktop-file-validate "$desktop"
grep -qx 'Exec=githalo' "$desktop"
version=${name#GitHalo-}
grep -Fxq "X-AppImage-Version=${version%-linux-x86_64.AppImage}" "$desktop"
[[ -x $root/AppRun && -s $root/.DirIcon && -s $root/dev.githalo.app.svg ]]
[[ -s $root/usr/share/doc/githalo/copyright && -s $root/usr/share/doc/appimage-runtime/copyright ]]

# Do not silently raise the libc baseline when changing compilers or libraries.
for elf in "$root/usr/bin/githalo" "$root"/usr/lib/*.so.*; do
  readelf -WV "$elf" | awk '
    /Name: GLIBC_/ && !/Flags: WEAK/ {
      split($3, v, /[_.]/)
      if (v[2] != 2 || v[3] > 35) { print "Unsupported glibc requirement:", $3; bad=1 }
    }
    END {exit bad}'
done
/lib64/ld-linux-x86-64.so.2 --library-path "$root/usr/lib" --list "$root/usr/bin/githalo" > "$tmp/libs"
for lib in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
  grep -F "$lib => $root/usr/lib/$lib " "$tmp/libs"
done

start_client() {
  setsid "$@" >> "$tmp/client.log" 2>&1 &
  pid=$!
  for _ in {1..150}; do
    kill -0 "$pid" 2>/dev/null || break
    if [[ -s $GITHALO_DB ]] && xwininfo -name GitHalo 2>/dev/null | grep -q 'Map State: IsViewable'; then
      return 0
    fi
    sleep 0.2
  done
  echo 'GitHalo did not open a visible X11 window.' >&2
  return 1
}

# Initialize a real, empty registry, then exercise the runtime with a local
# checkout and a wrapper around the host Git. No network or user repositories.
printf 'auto_check_updates=false\nauto_fetch_interval=off\n' > "$HOME/preferences.ini"
# Test the fallback even on runners with the full system keyboard stack.
start_client /lib64/ld-linux-x86-64.so.2 --library-path "$root/usr/lib" "$root/usr/bin/githalo"
stop_client
git clone -q --branch base "$fixture" "$HOME/sample repo"
repo_hex=$(printf %s "$HOME/sample repo" | od -An -v -tx1 | tr -d ' \n')
sqlite3 "$GITHALO_DB" "INSERT INTO worktrees(root) VALUES (X'$repo_hex');"
export HOST_GIT HOST_LIBRARY_PATH="${LD_LIBRARY_PATH:-}"
HOST_GIT=$(command -v git)
cat > "$HOME/git-probe" <<'EOF'
#!/bin/sh
set -e
[ "${LD_LIBRARY_PATH:-}" = "$HOST_LIBRARY_PATH" ]
"$HOST_GIT" "$@"
case " $* " in *" status "*) touch "$HOME/git-ok";; esac
EOF
chmod +x "$HOME/git-probe"
printf 'git_path=%s/git-probe\n' "$HOME" >> "$HOME/preferences.ini"
start_client "${runner[@]}" "$image" --appimage-extract-and-run
for _ in {1..100}; do
  if [[ -f $HOME/git-ok ]]; then
    kill -0 "$pid"
    echo 'AppImage opened the repository using host Git.'
    exit 0
  fi
  sleep 0.2
done
echo 'No successful git status from the AppImage.' >&2
exit 1
