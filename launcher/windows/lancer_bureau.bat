@echo off
setlocal
REM ============================================================
REM  LaRuche v2 - APPLICATION DE BUREAU
REM
REM  La meme interface web, dans sa propre fenetre. La coque ne
REM  contient aucun front: elle ouvre une fenetre sur le noeud
REM  local, qui sert deja la SPA. Rien n'est duplique.
REM
REM  Difference avec lancer_butinage.bat: c'est la coque qui
REM  demarre le noeud, et qui l'arrete en se fermant. Si un
REM  noeud tourne deja (ce .bat-la, ou le service Windows), elle
REM  s'y raccroche et le laisse vivre apres elle.
REM ============================================================
cd /d "%~dp0..\..\laruche"

REM --- Moteur agentique : butinage ---
set "RUCHE_MOTEUR=butinage"

REM --- Backend memoire ---
REM   Plus besoin de le poser: SQLite est desormais le defaut. La ligne reste
REM   commentee pour memoire, et pour le jour ou tu voudrais du volatile:
REM set "LARUCHE_MEMOIRE_BACKEND=memory"

REM --- Foyer de la ruche (memoire, sessions, skills, secrets) ---
REM   Par defaut: %%APPDATA%%\LaRuche, le meme quel que soit le lanceur.
REM   Decommente pour travailler SUR LaRuche: l'agent voit alors le code source
REM   dans son repertoire de travail, ce qui n'est pas le cas depuis AppData.
REM set "LARUCHE_DATA_DIR=%~dp0..\..\laruche"

REM --- Rendre CETTE ruche joignable depuis le reseau (telephone, autre PC) ---
REM   Par defaut le noeud n'ecoute que sur 127.0.0.1: rien de ce qui n'est pas
REM   cette machine ne peut l'atteindre. C'est un choix, toutes les routes ne sont
REM   pas bonnes a exposer. Le QR code des Parametres > Reseau affiche pourtant
REM   l'adresse LAN, la seule qui veuille dire quelque chose pour un telephone:
REM   sans la ligne ci-dessous il pointe une adresse ou personne ne repond.
REM set "LARUCHE_BIND_LAN=1"

REM --- Viser une ruche du reseau au lieu de la machine locale ---
REM   Avec cette variable, la coque n'en demarre aucune et se connecte a celle-la.
REM   La ruche visee doit avoir ete lancee avec LARUCHE_BIND_LAN=1, sinon elle
REM   s'annonce sur le reseau sans y repondre.
REM set "LARUCHE_URL=http://192.168.1.20:8419"

REM --- Recherche web : decommente UNE ligne pour une vraie API ---
REM set "LARUCHE_TAVILY_KEY=tvly-xxxxxxxxxxxxxxxx"
REM set "LARUCHE_BRAVE_KEY=BSA-xxxxxxxxxxxxxxxx"
REM set "LARUCHE_SEARXNG_URL=http://localhost:8888"

REM --- Embeddings semantiques de la memoire (recall par sens) ---
set "LARUCHE_EMBED_URL=http://localhost:11434"
set "LARUCHE_EMBED_MODEL=nomic-embed-text"

echo.
echo ============================================================
echo  LARUCHE - APPLICATION DE BUREAU
echo  Moteur  : %RUCHE_MOTEUR%
if defined LARUCHE_DATA_DIR (
    echo  Foyer   : %LARUCHE_DATA_DIR%
) else (
    echo  Foyer   : %APPDATA%\LaRuche
)
if defined LARUCHE_URL (
    echo  Ruche   : %LARUCHE_URL%  ^(distante, aucun noeud local demarre^)
) else (
    echo  Ruche   : locale, demarree par la fenetre
)
echo ============================================================
echo.
echo IMPORTANT : ferme toute fenetre LaRuche deja ouverte, sinon le .exe
echo est verrouille au build.
echo.

echo === Build du noeud et de la coque ===
REM --- Skills livres avec le depot: deposer ceux qui MANQUENT dans le foyer ---
REM   Le noeud lit `skills/` dans son FOYER, pas dans le depot: sans ce depot
REM   automatique, un skill ajoute au depot reste invisible pour l'agent.
REM   On depose ce qui manque et ce qui a ete corrige depuis, sans jamais ecraser
REM   un skill edite sur place: xcopy /d compare les dates et tranche seul.
set "FOYER_SKILLS=%LARUCHE_DATA_DIR%"
if not defined FOYER_SKILLS set "FOYER_SKILLS=%APPDATA%\LaRuche"
if not exist "%FOYER_SKILLS%\skills" mkdir "%FOYER_SKILLS%\skills" >nul 2>&1
for /d %%S in ("skills\*") do (
    if exist "%%S\SKILL.md" (
        REM  /d ne recopie QUE si la version du depot est plus recente que celle du
        REM  foyer. Un skill edite sur place, ou cree par le curateur, porte une date
        REM  posterieure et survit donc; une version livree corrigee, elle, arrive
        REM  enfin. Sans le /d, web-research est reste des semaines sans mentionner
        REM  web_discover chez un utilisateur alors que le depot l'expliquait.
        xcopy /d /e /i /q /y "%%S" "%FOYER_SKILLS%\skills\%%~nxS\" >nul
    )
)

REM  Le workspace entier, et non une liste de paquets. Une liste se perime en
REM  silence: c'est exactement ce qui est arrive au niveau du Cargo.toml, ou
REM  `laruche-bureau` manquait aux default-members et ou un `cargo build --release`
REM  laissait laruche.exe a la version d'avant sans rien dire. Les default-members
REM  portent desormais tout ce qu'il faut, donc une seule commande suffit ici.
cargo build --release
if errorlevel 1 (
    echo.
    echo !! Echec du build. Voir les erreurs ci-dessus.
    pause
    exit /b 1
)
REM Le moteur llama.cpp integre: prepare une fois (release epinglee, sha256
REM verifie, ~18 Mo), reutilise ensuite. Sans lui, le fournisseur « LaRuche
REM local » et les embeddings integres restent indisponibles.
if not exist "moteurs\llama.cpp\windows-x86_64\llama-server.exe" (
    echo === Preparation du moteur llama.cpp integre (une fois) ===
    powershell -NoProfile -ExecutionPolicy Bypass -File "..\scripts\moteurs\preparer_llama_cpp.ps1" windows-x86_64
    if errorlevel 1 echo Moteur llama.cpp non prepare : le fournisseur LaRuche local sera indisponible.
)

echo.
echo === Ouverture de la fenetre ===
REM Pas de sonde ni de navigateur a lancer ici: la coque attend elle-meme une vraie
REM reponse HTTP du noeud avant d'afficher la page. C'est ce qui evite d'ouvrir sur
REM une interface a moitie chargee, qui reclamait un F5.
target\release\laruche.exe

endlocal
