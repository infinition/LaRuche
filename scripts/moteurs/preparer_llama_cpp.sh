#!/bin/bash
# Prépare le moteur llama.cpp livré avec LaRuche (macOS, Linux).
#
#   scripts/moteurs/preparer_llama_cpp.sh                # plateforme courante
#   scripts/moteurs/preparer_llama_cpp.sh linux-x86_64   # une plateforme donnée
#   scripts/moteurs/preparer_llama_cpp.sh --destination DOSSIER [plateforme]
#
# Lit scripts/moteurs/llama.cpp.lock (build épinglé, asset, sha256), télécharge
# l'archive officielle de la release GitHub de llama.cpp, vérifie son sha256,
# et ne garde que llama-server et ses bibliothèques partagées dans
#   <destination>/llama.cpp/<plateforme>/
# La destination par défaut est laruche/moteurs/ (ignorée par git). Le nœud
# cherche le moteur à côté de son exécutable (target/*/moteurs, ou le dossier
# de l'application livrée), puis dans le profil, puis sur le PATH.
#
# Aucun téléchargement n'a lieu si l'archive vérifiée est déjà en cache dans
# <destination>/.cache/. Une empreinte fausse arrête tout : rien n'est extrait.
set -euo pipefail

ici="$(cd "$(dirname "$0")" && pwd)"
racine="$(cd "$ici/../.." && pwd)"
verrou="$ici/llama.cpp.lock"
destination="$racine/laruche/moteurs"
plateforme=""

while [ $# -gt 0 ]; do
    case "$1" in
        --destination) destination="$2"; shift 2 ;;
        -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
        *) plateforme="$1"; shift ;;
    esac
done

if [ -z "$plateforme" ]; then
    os=$(uname -s | tr '[:upper:]' '[:lower:]')
    arch=$(uname -m)
    case "$os" in darwin) os=macos ;; linux) os=linux ;; *) echo "Système non géré : $os"; exit 1 ;; esac
    case "$arch" in arm64|aarch64) arch=aarch64 ;; x86_64|amd64) arch=x86_64 ;; *) echo "Architecture non gérée : $arch"; exit 1 ;; esac
    plateforme="$os-$arch"
fi

build=$(awk '$1=="build"{print $2}' "$verrou")
ligne=$(awk -v p="$plateforme" '$1==p{print $2" "$3}' "$verrou")
if [ -z "$ligne" ]; then
    echo "Plateforme inconnue dans $verrou : $plateforme"
    exit 1
fi
asset=${ligne%% *}
sha_attendu=${ligne##* }
url="https://github.com/ggml-org/llama.cpp/releases/download/$build/$asset"

cache="$destination/.cache"
mkdir -p "$cache"
archive="$cache/$asset"

verifier() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
    else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

if [ -f "$archive" ] && [ "$(verifier "$archive")" = "$sha_attendu" ]; then
    echo "Archive déjà vérifiée : $asset"
else
    echo "Téléchargement de $asset ($build)…"
    curl -fL --retry 3 -o "$archive.part" "$url"
    obtenu=$(verifier "$archive.part")
    if [ "$obtenu" != "$sha_attendu" ]; then
        rm -f "$archive.part"
        echo "sha256 inattendu pour $asset"
        echo "  attendu : $sha_attendu"
        echo "  obtenu  : $obtenu"
        exit 1
    fi
    mv "$archive.part" "$archive"
fi

cible="$destination/llama.cpp/$plateforme"
tmp=$(mktemp -d "$cache/extraction.XXXXXX")
case "$asset" in
    *.tar.gz) tar -xzf "$archive" -C "$tmp" ;;
    *.zip) unzip -q "$archive" -d "$tmp" ;;
esac
# L'archive contient un dossier llama-bXXXX/ (Unix) ou les fichiers à plat (Windows).
source=$(find "$tmp" -maxdepth 2 \( -name 'llama-server' -o -name 'llama-server.exe' \) | head -1 | xargs dirname)
if [ -z "$source" ]; then echo "llama-server introuvable dans $asset"; exit 1; fi
rm -rf "$cible"
mkdir -p "$cible"
# Seulement le serveur et ses bibliothèques : les autres outils de la release
# (cli, bench, quantize…) ne servent pas au nœud et pèsent lourd.
for f in "$source"/llama-server "$source"/llama-server.exe "$source"/lib*.dylib "$source"/lib*.so* "$source"/*.dll "$source"/LICENSE; do
    [ -e "$f" ] || continue
    case "$(basename "$f")" in
        # Private libraries of the OTHER tools (cli, bench, quantize…): not needed.
        *-impl.*) case "$(basename "$f")" in *server-impl.*) ;; *) continue ;; esac ;;
    esac
    cp -R "$f" "$cible/"
done
chmod +x "$cible/llama-server" 2>/dev/null || true
cat > "$cible/PROVENANCE.txt" <<FIN
llama.cpp $build (https://github.com/ggml-org/llama.cpp/releases/tag/$build)
asset : $asset
sha256 : $sha_attendu
Préparé par scripts/moteurs/preparer_llama_cpp.sh le $(date -u +%Y-%m-%dT%H:%M:%SZ)
Licence : MIT (voir LICENSE dans ce dossier)
FIN
rm -rf "$tmp"
echo "Moteur prêt : $cible ($(du -sh "$cible" | cut -f1))"
"$cible/llama-server" --version 2>&1 | head -1 || true
