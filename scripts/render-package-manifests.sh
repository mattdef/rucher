#!/usr/bin/env bash
# Génère SHA256SUMS et des manifestes de paquets (Homebrew, Scoop, winget, AUR)
# à partir des archives de release, puis les archive dans un bundle `packaging`.
#
# Usage : scripts/render-package-manifests.sh <version> <dossier-artefacts>
# Le dossier d'artefacts doit contenir les 4 archives produites par release.yml.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "Usage: $0 <version> <artifacts-dir>" >&2
  exit 2
fi

version="$1"
artifacts="$2"
if [ -z "$version" ]; then
  echo "version vide" >&2
  exit 2
fi
if [ ! -d "$artifacts" ]; then
  echo "dossier d'artefacts introuvable: $artifacts" >&2
  exit 2
fi

repo="${RUCHER_REPO:-mattdef/rucher}"
base_url="https://github.com/${repo}/releases/download/v${version}"

linux_x64="rucher-${version}-x86_64-unknown-linux-gnu.tgz"
windows_x64="rucher-${version}-x86_64-pc-windows-msvc.zip"
macos_arm64="rucher-${version}-aarch64-apple-darwin.tgz"
macos_x64="rucher-${version}-x86_64-apple-darwin.tgz"

cd "$artifacts"
for archive in "$linux_x64" "$windows_x64" "$macos_arm64" "$macos_x64"; do
  if [ ! -f "$archive" ]; then
    echo "archive manquante: $archive" >&2
    exit 1
  fi
done

# SHA256SUMS couvre exactement les 4 archives de release (pas le bundle packaging).
archives=("$linux_x64" "$windows_x64" "$macos_arm64" "$macos_x64")
sha256sum "${archives[@]}" | LC_ALL=C sort -k2 > SHA256SUMS

hash_for() {
  local file="$1"
  local hash
  hash="$(awk -v f="$file" '$2 == f { print $1 }' SHA256SUMS)"
  if [ -z "$hash" ]; then
    echo "empreinte introuvable pour $file" >&2
    exit 1
  fi
  printf '%s' "$hash"
}

hash_linux="$(hash_for "$linux_x64")"
hash_windows="$(hash_for "$windows_x64")"
hash_macos_arm="$(hash_for "$macos_arm64")"
hash_macos_x64="$(hash_for "$macos_x64")"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/packaging/homebrew" "$stage/packaging/scoop" "$stage/packaging/winget" "$stage/packaging/aur"

# --- Homebrew (tap) ---------------------------------------------------------
cat > "$stage/packaging/homebrew/rucher.rb" <<EOF
# Formula générée par scripts/render-package-manifests.sh pour Rucher ${version}.
class Rucher < Formula
  desc "Serveur local, providers et TUI pour piloter des agents de code"
  homepage "https://github.com/${repo}"
  version "${version}"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "${base_url}/${macos_arm64}"
      sha256 "${hash_macos_arm}"
    else
      url "${base_url}/${macos_x64}"
      sha256 "${hash_macos_x64}"
    end
  end

  on_linux do
    url "${base_url}/${linux_x64}"
    sha256 "${hash_linux}"
  end

  def install
    bin.install "rucher"
    bash_completion.install "completions/rucher.bash" => "rucher"
    zsh_completion.install "completions/rucher.zsh" => "_rucher"
    fish_completion.install "completions/rucher.fish"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/rucher --version")
  end
end
EOF

# --- Scoop ------------------------------------------------------------------
cat > "$stage/packaging/scoop/rucher.json" <<EOF
{
  "version": "${version}",
  "description": "Serveur local, providers et TUI pour piloter des agents de code",
  "homepage": "https://github.com/${repo}",
  "license": "MIT",
  "architecture": {
    "64bit": {
      "url": "${base_url}/${windows_x64}",
      "hash": "${hash_windows}"
    }
  },
  "bin": "rucher.exe",
  "checkver": {
    "github": "https://github.com/${repo}"
  },
  "autoupdate": {
    "architecture": {
      "64bit": {
        "url": "https://github.com/${repo}/releases/download/v\$version/rucher-\$version-x86_64-pc-windows-msvc.zip"
      }
    }
  }
}
EOF

# --- winget (manifestes multi-fichiers prêts à soumettre) -------------------
hash_windows_upper="$(printf '%s' "$hash_windows" | tr '[:lower:]' '[:upper:]')"
cat > "$stage/packaging/winget/mattdef.Rucher.yaml" <<EOF
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.version.1.4.0.schema.json
PackageIdentifier: mattdef.Rucher
PackageVersion: ${version}
DefaultLocale: en-US
ManifestType: version
ManifestVersion: 1.4.0
EOF
cat > "$stage/packaging/winget/mattdef.Rucher.installer.yaml" <<EOF
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.installer.1.4.0.schema.json
PackageIdentifier: mattdef.Rucher
PackageVersion: ${version}
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
  - RelativeFilePath: rucher.exe
    PortableCommandAlias: rucher
Installers:
  - Architecture: x64
    InstallerUrl: ${base_url}/${windows_x64}
    InstallerSha256: ${hash_windows_upper}
ManifestType: installer
ManifestVersion: 1.4.0
EOF
cat > "$stage/packaging/winget/mattdef.Rucher.locale.en-US.yaml" <<EOF
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.defaultLocale.1.4.0.schema.json
PackageIdentifier: mattdef.Rucher
PackageVersion: ${version}
PackageLocale: en-US
Publisher: mattdef
PackageName: Rucher
PackageUrl: https://github.com/${repo}
License: MIT
LicenseUrl: https://github.com/${repo}/blob/main/LICENSE
ShortDescription: Serveur local, providers et TUI pour piloter des agents de code.
Description: Rucher expose un serveur local, des providers d'agents (ACP, Codex, fake) et une TUI terminal.
Moniker: rucher
Tags:
  - cli
  - tui
  - agents
  - developer-tools
ManifestType: defaultLocale
ManifestVersion: 1.4.0
EOF

# --- AUR (binaire précompilé, x86_64 Linux) ---------------------------------
cat > "$stage/packaging/aur/PKGBUILD" <<EOF
# Maintainer: à renseigner avant soumission AUR
pkgname=rucher-bin
_pkgname=rucher
pkgver=${version}
pkgrel=1
pkgdesc="Serveur local, providers et TUI pour piloter des agents de code"
arch=('x86_64')
url="https://github.com/${repo}"
license=('MIT')
provides=("\${_pkgname}")
conflicts=("\${_pkgname}")
source_x86_64=("\${_pkgname}-\${pkgver}-x86_64-unknown-linux-gnu.tgz::${base_url}/${linux_x64}")
sha256sums_x86_64=('${hash_linux}')

package() {
  install -Dm755 "\${srcdir}/\${_pkgname}" "\${pkgdir}/usr/bin/\${_pkgname}"
  install -Dm644 "\${srcdir}/completions/rucher.bash" "\${pkgdir}/usr/share/bash-completion/completions/\${_pkgname}"
  install -Dm644 "\${srcdir}/completions/rucher.zsh" "\${pkgdir}/usr/share/zsh/site-functions/_\${_pkgname}"
  install -Dm644 "\${srcdir}/completions/rucher.fish" "\${pkgdir}/usr/share/fish/vendor_completions.d/\${_pkgname}.fish"
  install -Dm644 "\${srcdir}/LICENSE" "\${pkgdir}/usr/share/licenses/\${pkgname}/LICENSE"
}
EOF

tar -czf "rucher-${version}-packaging.tar.gz" -C "$stage" packaging
echo "SHA256SUMS et manifestes générés dans $artifacts (bundle: rucher-${version}-packaging.tar.gz)"
