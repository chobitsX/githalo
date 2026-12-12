#!/usr/bin/env bash
set -euo pipefail

if [[ $(dpkg --print-architecture) != amd64 ]]; then
  printf '%s\n' 'The GitHalo DEB must be built in an amd64 environment.' >&2
  exit 1
fi

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd -- "$script_dir/../.." && pwd)
manifest="$repo/client/Cargo.toml"
metadata=$(cargo metadata --manifest-path "$manifest" --locked --no-deps --format-version 1)
version=$(jq -er '.packages[] | select(.name == "githalo") | .version' <<< "$metadata")
if [[ -n ${GITHALO_DEB_PREVIEW:-} ]]; then
  if [[ ! $GITHALO_DEB_PREVIEW =~ ^[0-9]+\.[0-9]+$ ]]; then
    printf '%s\n' 'GITHALO_DEB_PREVIEW must be a run number and attempt, separated by a dot.' >&2
    exit 1
  fi
  version+="~preview.$GITHALO_DEB_PREVIEW"
fi
if [[ ${GITHALO_RELEASE_REF:-} == v* && $GITHALO_RELEASE_REF != "v$version" ]]; then
  printf 'Release tag %s does not match DEB version %s.\n' "$GITHALO_RELEASE_REF" "$version" >&2
  exit 1
fi
dpkg --validate-version "$version"

output=${1:-$(jq -er '.target_directory' <<< "$metadata")/packages}
mkdir -p -- "$output"
output=$(cd -- "$output" && pwd)
scratch=$(mktemp -d "$output/.githalo-deb.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT

binary=$(cargo build --manifest-path "$manifest" --locked --release --bin githalo \
  --target x86_64-unknown-linux-gnu --message-format=json-render-diagnostics \
  | jq -r 'select(.reason == "compiler-artifact" and .target.name == "githalo") | .executable // empty')
if [[ ! -x $binary ]]; then
  printf '%s\n' 'Cargo did not produce the GitHalo executable.' >&2
  exit 1
fi

app_id=dev.githalo.app
root="$scratch/package"
install -Dm755 "$binary" "$root/usr/bin/githalo"
install -Dm644 "$script_dir/$app_id.desktop" "$root/usr/share/applications/$app_id.desktop"
install -Dm644 "$repo/docs/design/githalo-logo.svg" \
  "$root/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
install -dm755 "$root/usr/share/doc/githalo" "$root/DEBIAN" "$scratch/debian"
{
  printf '%s\n\n' 'Source: https://github.com/chobitsX/githalo'
  cat "$repo/NOTICE"
  printf '\n'
  cat "$repo/LICENSE"
} > "$root/usr/share/doc/githalo/copyright"

maintainer='GitHalo Contributors <chobitsX@users.noreply.github.com>'
cat > "$scratch/debian/control" <<EOF
Source: githalo
Section: vcs
Priority: optional
Maintainer: $maintainer

Package: githalo
Architecture: amd64
Description: Native Git client for managing multiple repositories
EOF
shared_dependencies=$(cd -- "$scratch" && dpkg-shlibdeps -O -e "$root/usr/bin/githalo")
shared_dependencies=${shared_dependencies#shlibs:Depends=}
installed_size=$(du -sk -- "$root" | cut -f1)
cat > "$root/DEBIAN/control" <<EOF
Package: githalo
Version: $version
Architecture: amd64
Section: vcs
Priority: optional
Maintainer: $maintainer
Installed-Size: $installed_size
Homepage: https://github.com/chobitsX/githalo
Depends: $shared_dependencies, git (>= 1:2.43), libvulkan1, libwayland-client0, xdg-utils, xdg-desktop-portal, xdg-desktop-portal-gtk | xdg-desktop-portal-backend
Description: Native Git client for managing multiple repositories
 Browse Git history and diffs, manage Git worktrees, and track sync status
 for groups of repositories in a single window.
EOF

# GitHub Releases normalizes tildes in asset filenames.
asset_version=${version/\~/.}
filename="GitHalo-$asset_version-linux-amd64.deb"
dpkg-deb --root-owner-group --build "$root" "$scratch/$filename"
(cd -- "$scratch" && sha256sum "$filename" > "$filename.sha256")
mv -- "$scratch/$filename" "$scratch/$filename.sha256" "$output/"
printf '%s\n' "$output/$filename" "$output/$filename.sha256"
