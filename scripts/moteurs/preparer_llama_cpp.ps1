# Prépare le moteur llama.cpp livré avec LaRuche (Windows).
#
#   scripts\moteurs\preparer_llama_cpp.ps1                    # windows-x86_64 (CPU)
#   scripts\moteurs\preparer_llama_cpp.ps1 windows-x86_64-vulkan
#   scripts\moteurs\preparer_llama_cpp.ps1 -Destination DOSSIER [plateforme]
#
# Même contrat que preparer_llama_cpp.sh : lit llama.cpp.lock, télécharge
# l'archive officielle, vérifie le sha256, ne garde que llama-server.exe et
# ses DLL dans <destination>\llama.cpp\<plateforme>\.
param(
    [string]$Plateforme = "windows-x86_64",
    [string]$Destination = ""
)
$ErrorActionPreference = "Stop"
$ici = Split-Path -Parent $MyInvocation.MyCommand.Path
$racine = Resolve-Path (Join-Path $ici "..\..")
if (-not $Destination) { $Destination = Join-Path $racine "laruche\moteurs" }
$verrou = Join-Path $ici "llama.cpp.lock"

$lignes = Get-Content $verrou | Where-Object { $_ -and -not $_.StartsWith("#") }
$build = ($lignes | Where-Object { $_ -match '^build\s' }) -split '\s+' | Select-Object -Index 1
$entree = $lignes | Where-Object { ($_ -split '\s+')[0] -eq $Plateforme }
if (-not $entree) { throw "Plateforme inconnue dans llama.cpp.lock : $Plateforme" }
$champs = $entree -split '\s+'
$asset = $champs[1]; $shaAttendu = $champs[2]
$url = "https://github.com/ggml-org/llama.cpp/releases/download/$build/$asset"

$cache = Join-Path $Destination ".cache"
New-Item -ItemType Directory -Force $cache | Out-Null
$archive = Join-Path $cache $asset

function Sha256($p) { (Get-FileHash -Algorithm SHA256 $p).Hash.ToLower() }

if ((Test-Path $archive) -and ((Sha256 $archive) -eq $shaAttendu)) {
    Write-Host "Archive déjà vérifiée : $asset"
} else {
    Write-Host "Téléchargement de $asset ($build)…"
    Invoke-WebRequest -Uri $url -OutFile "$archive.part"
    $obtenu = Sha256 "$archive.part"
    if ($obtenu -ne $shaAttendu) {
        Remove-Item "$archive.part" -Force
        throw "sha256 inattendu pour $asset (attendu $shaAttendu, obtenu $obtenu)"
    }
    Move-Item "$archive.part" $archive -Force
}

$cible = Join-Path $Destination "llama.cpp\$Plateforme"
$tmp = Join-Path $cache ("extraction-" + [guid]::NewGuid().ToString("n"))
Expand-Archive -Path $archive -DestinationPath $tmp -Force
$serveur = Get-ChildItem -Path $tmp -Recurse -Filter "llama-server.exe" | Select-Object -First 1
if (-not $serveur) { throw "llama-server.exe introuvable dans $asset" }
$source = $serveur.DirectoryName
if (Test-Path $cible) { Remove-Item $cible -Recurse -Force }
New-Item -ItemType Directory -Force $cible | Out-Null
Copy-Item (Join-Path $source "llama-server.exe") $cible
Get-ChildItem -Path $source -Filter "*.dll" | Where-Object { $_.Name -notmatch '-impl\.dll$' -or $_.Name -match 'server-impl' } | Copy-Item -Destination $cible
if (Test-Path (Join-Path $source "LICENSE")) { Copy-Item (Join-Path $source "LICENSE") $cible }
@"
llama.cpp $build (https://github.com/ggml-org/llama.cpp/releases/tag/$build)
asset : $asset
sha256 : $shaAttendu
Préparé par scripts\moteurs\preparer_llama_cpp.ps1 le $((Get-Date).ToUniversalTime().ToString("s"))Z
Licence : MIT (voir LICENSE dans ce dossier)
"@ | Set-Content (Join-Path $cible "PROVENANCE.txt")
Remove-Item $tmp -Recurse -Force
Write-Host "Moteur prêt : $cible"
& (Join-Path $cible "llama-server.exe") --version 2>&1 | Select-Object -First 1
