#!/usr/bin/env bash
# Package the verified output of package.sh. No second Cargo build or root access.
set -euo pipefail
export LC_ALL=C

die() { printf '%s\n' "$*" >&2; exit 1; }

[[ $# == 1 ]] || die "Usage: $0 GitHalo-<version>-linux-amd64.deb"
[[ $(dpkg --print-architecture) == amd64 ]] || die 'The AppImage requires an amd64 build environment.'
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
deb=$(realpath -- "$1")
output=$(dirname -- "$deb")
name=$(basename -- "$deb")
[[ $name =~ ^GitHalo-[0-9A-Za-z.+-]+-linux-amd64\.deb$ ]] || die 'Unexpected DEB filename.'
[[ -f $deb && -f $deb.sha256 ]] || die 'Missing DEB or checksum.'
digest=$(sha256sum < "$deb")
[[ "${digest%% *}  $name" == "$(cat "$deb.sha256")" ]] || die 'Invalid DEB checksum or name.'
[[ $(dpkg-deb -f "$deb" Package) == githalo && $(dpkg-deb -f "$deb" Architecture) == amd64 ]] ||
  die 'Expected a GitHalo amd64 package.'
version=$(dpkg-deb -f "$deb" Version)
version=${version/\~/.}
[[ $name == "GitHalo-$version-linux-amd64.deb" ]] || die 'DEB filename and version disagree.'
filename="GitHalo-$version-linux-x86_64.AppImage"
scratch=$(mktemp -d "$output/.githalo-appimage.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
app="$scratch/GitHalo.AppDir"
dpkg-deb -x "$deb" "$app"

# Pin both artifacts. appimagetool otherwise downloads a rolling runtime.
fetch() {
  local file=$1 digest=$2 url=$3
  if [[ -n ${GITHALO_APPIMAGE_TOOLS:-} ]]; then
    cp -- "$GITHALO_APPIMAGE_TOOLS/$file" "$scratch/$file"
  else
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 --connect-timeout 15 \
      --max-time 180 -o "$scratch/$file" "$url"
  fi
  (cd "$scratch" && printf '%s  %s\n' "$digest" "$file" | sha256sum --check --strict)
}

fetch appimagetool-x86_64.AppImage ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 \
  https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
fetch runtime-x86_64 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d \
  https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
fetch runtime-LICENSE aa154fc9070614bbe7921f89db11efd1dba7a1f3a41685958110e2230f9c0ca1 \
  https://raw.githubusercontent.com/AppImage/type2-runtime/20251108/LICENSE
install -Dm644 "$scratch/runtime-LICENSE" "$app/usr/share/doc/appimage-runtime/copyright"

# Some Wayland desktops lack the X11 keyboard bridge. It must use the same
# libxkbcommon it was built with. Mixing versions can crash during X11 startup.
libdir=/usr/lib/x86_64-linux-gnu
for pair in libxkbcommon0:libxkbcommon.so.0 libxkbcommon-x11-0:libxkbcommon-x11.so.0 libxcb-xkb1:libxcb-xkb.so.1; do
  package=${pair%:*}
  library=${pair#*:}
  install -Dm644 "$libdir/$library" "$app/usr/lib/$library"
  install -Dm644 "/usr/share/doc/$package/copyright" "$app/usr/share/doc/$package/copyright"
done
strip --strip-unneeded "$app/usr/bin/githalo"

# Keep glibc, libxcb, Vulkan drivers, desktop services and Git on the host.
id=dev.githalo.app
desktop="usr/share/applications/$id.desktop"
sed -i 's|^Exec=/usr/bin/githalo$|Exec=githalo|' "$app/$desktop"
grep -qx 'Exec=githalo' "$app/$desktop"
desktop-file-validate "$app/$desktop"
install -m755 "$script_dir/AppRun" "$app/AppRun"
ln -s "$desktop" "$app/$id.desktop"
ln -s "usr/share/icons/hicolor/scalable/apps/$id.svg" "$app/$id.svg"
ln -s "$id.svg" "$app/.DirIcon"

# Extract only the build tool on CI hosts without /dev/fuse.
cd "$scratch"
chmod +x appimagetool-x86_64.AppImage
${GITHALO_APPIMAGE_RUNNER:+"$GITHALO_APPIMAGE_RUNNER"} ./appimagetool-x86_64.AppImage --appimage-extract >/dev/null
ARCH=x86_64 VERSION="$version" ./squashfs-root/AppRun --runtime-file "$scratch/runtime-x86_64" \
  --comp zstd --mksquashfs-opt=-Xcompression-level --mksquashfs-opt=10 \
  --no-appstream "$app" "$filename"
chmod 0755 "$filename"
sha256sum "$filename" > "$filename.sha256"
mv -- "$filename" "$filename.sha256" "$output/"
printf '%s\n' "$output/$filename" "$output/$filename.sha256"
