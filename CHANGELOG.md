# Changelog

## [1.8.0] - 2026-12-30

### Ajout

- Fournisseur « Apple, sur ce Mac » (macOS 26 et plus recent) : un pont Swift joint le
  framework FoundationModels depuis le binaire, donc ni terminal, ni licence a accepter
  a la main, ni processus tiers. Ni adresse ni cle, rien a telecharger : le modele
  appartient au systeme et il est partage. Son profil est cree une fois sur un Mac et
  n est jamais reimpose. Contexte de 8192 tokens, entree et sortie confondues ; outils
  par le rail texte comme le moteur livre ; une mission portant une image est rejouee
  sans elle. Les embeddings restent sur le moteur que LaRuche embarque, Apple n en
  exposant aucun.

- Moteur llama.cpp livre et pilote par LaRuche (crate `laruche-local`) : release
  epinglee b10988 (0.4.1) et verifiee, un processus par role (chat, embeddings), demarrage a
  la demande, verification avant « pret », redemarrages bornes, aucun orphelin, journaux
  plafonnes. Fournisseur « LaRuche local » sans adresse ni cle, integre au chemin
  OpenAI-compatible existant (streaming, annulation, outils, images).
- Parametres > Modeles locaux : catalogue des GGUF du dossier de profil lu dans les
  en-tetes (role, quantification, contexte, dimensions, projecteur vision), import par
  copie ou reference, detection des depots manuels, suppression sure, telechargements
  depuis un catalogue verifie (sha256 Hugging Face) ou une URL, reprise apres coupure,
  reglages du moteur par modele (simple, avance, expert), association et test des
  projecteurs mmproj, recommandations selon la machine (budget memoire et memoire
  libre affichee). Catalogue grand public : Nomic, EmbeddingGemma, BGE-M3, Llama 3.2,
  Phi-4 mini, Qwen3 4B/8B/14B/30B-A3B, Gemma 3n E2B/E4B, Gemma 3 4B/12B (vision),
  Ornith 9B (vision), Qwen2.5-VL 7B, GPT-OSS 20B, Mistral Small 3.2 (vision), avec le
  choix de la quantification (Q4/Q5/Q6/Q8) par entree.
- Moteur de chat : dechargement optionnel apres inactivite (desactive par defaut,
  Parametres > moteur integre) ; deux emplacements et cache KV unifie pour que les
  requetes annexes (consolidation, titres) ne vident pas le cache de la conversation ;
  liste d'outils, catalogue d'outils et catalogue de skills stables par conversation
  pour que le prefixe du prompt reste en cache (un tour n'evalue que la fin du prompt :
  environ 400 jetons au lieu de 12 000 mesures avec un modele local). Le fournisseur
  LaRuche local recoit ses outils en signatures texte compactes, sans tableau JSON de
  schemas (premier tour : 5 800 jetons au lieu de 11 000). Le moteur de chat local se charge au
  demarrage du noeud et au choix du modele, plus au premier message. Le raisonnement
  d'un modele qui pense s'affiche en direct dans le fil, distinct de la reponse
  (couleur et taille reglables dans le theme, bouton « Afficher la reflexion »), et
  dans la langue de l'utilisateur ; l'inspecteur de prompt montre tout ce qui part.
- Les notifications ne s'affichent plus pour la conversation ouverte, et se posent en
  haut a droite, plus sur le bouton d'envoi.
- Memoire : etat reel des embeddings (couverture comptee en base, disponibilite du
  service), vectorisation continue et reprenable, choix du modele d'embeddings dans les
  parametres avec identite d'espace vectoriel fiable et calibration mesuree par modele,
  mode de recherche explicite (par sens / mots exacts).

### Correction

- Les evenements du noeud n'atteignaient jamais le tableau de bord (module console non
  enregistre) ; la selection dynamique d'outils ne trouvait plus le catalogue des skills.

## [1.7.0] - 2026-09-14

### Change

- Lanceurs harmonises sur Windows, Linux et macOS : compilation des Apps,
  bureau client, decouverte reseau et embeddings.
- DS Studio 1.8.1 : suivi de la cellule active, coloration du code et corrections
  de persistance du noyau Python.
- Dames 1.4.1 et 2048 1.5.1 : boucle agent, reprise sur erreur, fin de partie et
  selection de l'objectif 2048 corriges.
- Suivi du chat maintenu pendant les mises a jour du contenu ; une action de
  navigation de l'utilisateur suspend le suivi.


- Apps de reference : guides LLM complets pour 2048 1.2.0 et Dames 1.1.0, rappels
  des regles dans l'etat, camp agent dynamique, rafles identifiees par chemin, victoire
  2048 distincte d'une partie bloquee.
- DS Studio 1.3.0 : stockage decoupe selon les octets UTF-8 reels et ecrit sequentiellement,
  suivi et demande de sauvegarde via actions, revisions des datasets, export CSV pagine
  sans couper les lignes. Refus d'executer un carnet avec un noyau d'un autre langage.
- Raccordement bidirectionnel Apps/agents: decouverte, guide, ouverture, attente Ready et
  actions declarees avec schemas. Les autorisations sont controlees cote serveur par compte.
- Panneau de consentement et de permissions par App, droits herites ou specifiques par agent,
  bibliotheque d'agents avec provider/modele et contextes distincts par partie.
- Le 2048 1.1.0 propose un tour LLM valide par son moteur, un mode Auto et Pause. Tests
  navigateur isoles avec provider local controle et revocation des droits pendant un appel.
- Les Apps proposent **Panneau**, partage avec les onglets detachables des Parametres,
  et **Fenetre**, qui conserve la fenetre independante. Le panneau reste actif pendant
  la navigation et ferme son bridge quand il est remplace ou que l'App est desactivee.
- Support des modules WebAssembly navigateur dans les paquets Apps: MIME, CORS des
  assets et CSP limitee au paquet. Exemple WASM Lab et guide de creation/packaging inclus.

- **Addons devient Apps** dans l'interface, les routes, le SDK et le format de paquet.
  Les nouveaux paquets utilisent `app.json` et l'extension `.laruche-app`.
- **Plugins devient Forged Tools** pour distinguer les outils JSON appelables par
  l'agent des Apps completes. Les nouveaux outils vivent dans
  `forged_tools/<nom>/tool.json` et utilisent `{{forged_tool_dir}}`.
- **Une App 2048 de reference** valide le SDK sans recompilation de LaRuche: package
  installable, stockage prive, clavier, tactile, icone et vue detachable. Le catalogue
  affiche maintenant les icones declarees par les Apps actives.

### Ajoute

- **Un controle de mission qui survit a un redemarrage.** Criteres, consignes, etat,
  effets incertains, repertoire de travail et empreintes des skills consultes sont
  ecrits dans le carnet. Une reprise repart de l'etat reel.
- **Un journal des operations.** Chaque appel d'outil est inscrit avant son execution,
  son resultat apres. A la reprise, une operation terminee est reutilisee; une
  operation commencee sans resultat devient incertaine et n'est pas rejouee. Une
  lecture ne suffit pas a lever cette incertitude, et les mutations suivantes
  attendent une reconciliation.
- **Un verrou exclusif par carnet et par iteration de mission.** Deux reprises du meme
  etat ne peuvent plus partir ensemble. Le verrou tombe avec le processus.
- **Des routes de secours completes**, `fallback_profiles`: provider, modele, endpoint,
  fenetre et protocole d'outils, huit au maximum, essayees dans l'ordre. Un nom de
  modele seul ne suffisait pas a changer de fournisseur. Les anciens
  `fallback_models` restent acceptes.
- **Un budget de jetons par mission**, `mission_budget_tokens`: une enveloppe partagee
  par les relances, la compaction et les sous-agents. Zero garde le mode sans plafond
  de jetons; les limites de passes et de delais restent actives.
- **Des jobs persistants**: contexte de travail, proprietaire, admission bornee, sortie
  bornee, et annulation par `cancel_job`. Un job retrouve en cours au redemarrage est
  signale comme interrompu, jamais relance tout seul.
- **Les routes de secours et le budget de mission dans les Parametres.** Ils
  n'existaient que dans l'API. Une cle ecrite en clair ne redescend jamais dans le
  navigateur: le formulaire montre la reference du coffre, et un champ laisse vide
  conserve la cle deja enregistree.

### Corrige

- **Un arret, une demande de clarification ou une reponse vide pouvait valoir
  reussite.** Les etapes ouvertes d'un plan sont conservees, et la fin porte ce qui
  manquait.
- **La compaction echappait aux protections de l'appel principal.** Les appels
  auxiliaires au modele passent par les memes delai, annulation et reservation de
  budget, et les enfants partagent le compteur en cours.
- **Une erreur en cours de flux devenait une reponse normale.** Les erreurs de lecture
  sont remontees, une fin de flux sans marqueur terminal n'est plus un succes, et
  Ollama ne bascule plus sur `generate` a la moindre erreur HTTP.
- **Du texte explicatif pouvait devenir une action.** Les actions textuelles sont
  reservees au protocole texte declare, et les schemas d'arguments sont valides
  recursivement, contraintes imbriquees comprises.
- **Une reprise ne restituait pas tout l'etat.** Le carnet est relu avec ses images
  externalisees et son repertoire de travail. Les carnets non termines ne sont plus
  supprimes au bout de trois jours.
- **Un changement d'identite d'embedder laissait d'anciens vecteurs en place.** Ils
  sont invalides sans supprimer les faits stockes.
- **Un chemin d'App avec lettre de lecteur passait hors de Windows.**
  `C:/Windows/x` etait lu comme un nom relatif ordinaire sur macOS et Linux. Le
  fichier restait dans le dossier de l'App, mais le verdict dependait du systeme.
- **Un test de securite ne s'executait jamais.** L'attribut `#[test]` etait ecrit deux
  fois sur la fonction precedente, ce qui avalait celui du controle d'en-tete CSP.
- **`reload_mcp` manquait a la procedure de connexion MCP**, alors qu'enregistrer un
  serveur ne le connecte pas et ne rend aucun de ses outils disponible. Le manuel des
  crons expliquait encore comment se passer de `run_now`, qui existe.

### Compatibilite

- Les anciens paquets `.laruche-addon`, manifestes `addon.json`, routes `/api/addons`
  et appels `LaRucheAddon` restent acceptes.
- Les dossiers `plugins/<nom>/plugin.json` sont migres sans ecrasement au demarrage.
  En cas de collision avec un dossier canonique, ils restent lisibles sur place. Les
  anciennes routes et le placeholder `{{plugin_dir}}` restent disponibles comme alias.

## [1.6.0] - 2026-09-03

Une version d'apparence, au sens propre. Le theme n'etait plus une palette mais
une trentaine de reglages epars, et la moitie des surfaces y echappaient encore:
un fond ecrit en dur ici, une couleur semantique repeinte la, un dessin pris pour
un panneau. Tout ce qui se voit suit desormais le theme, et le theme suit la
ruche plutot que le navigateur.

L'autre fil de cette serie est plus discret: plusieurs decisions correctes se
prenaient en silence. Une vigie qui se declenchait sans laisser de trace, un
delai de garde qui perdait des evenements au lieu de les differer, un fournisseur
annonce injoignable alors qu'il refusait simplement une cle. Le symptome pointait
chaque fois ailleurs que la cause.

### Ajoute

- **Le verre**, avec deux flous distincts: celui de l'image de fond et celui des
  panneaux. Les melanger obligeait a choisir entre une image lisible et des
  surfaces qui ont de la matiere. Les messages ont leurs propres reglages, parce
  qu'un message se lit longuement la ou un panneau se regarde peu.
- **Nature**, un theme livre qui porte sa propre image de fond, encodee dans le
  binaire. Les autres themes ne supposent aucun fond; celui-ci est concu avec le
  sien, et choisir le theme suffit a le retrouver entier, hors ligne compris.
- **L'agencement de l'ecran persiste**: le panneau detache se rouvre sur son
  onglet et a sa largeur, le partage garde sa page et la proportion de son
  separateur, le feed retrouve son etat, sa position et son epinglage.
- **Le feed epingle devient une colonne**, au meme titre que le panneau detache:
  il descend sous l'en-tete au lieu de monter par-dessus, et un reglage decide
  s'il se pose avant le panneau ou a l'extreme droite.
- **`reload_mcp`**: un agent qui vient d'enregistrer un serveur MCP peut le
  connecter sans redemarrer. Il n'existait que `reload_plugins`, qui recharge un
  tout autre dossier sans dire non, et l'agent en concluait qu'il fallait
  redemarrer, ce qu'il ne peut pas faire.
- **Un reglage pour garder les couleurs d'origine** du logo et des animations. Un
  theme repeint tout ce qui puise dans son accent, y compris la marque, alors
  qu'une marque est justement ce qui ne doit pas changer avec le decor.
- **Le declenchement d'une vigie laisse une trace** dans le flux, quel que soit le
  canal qui emporte la notification.

### Corrige

- **Un delai de garde qui perdait des evenements.** Une vigie de type commande
  observe 900 secondes de silence apres un tir. Applique a une regle qui ne peut
  etre vraie qu'au moment d'une transition, ce delai ne protege de rien: il
  faisait taire des evenements DISTINCTS. Pire, l'observation etait consommee
  pendant le silence, donc l'evenement n'etait pas differe mais perdu. Un arbre de
  regles sait maintenant dire s'il est evenementiel, et ce que le delai fait taire
  n'est plus consomme.
- **Un fournisseur annonce injoignable alors qu'il repondait.** Le controle
  sondait `/v1/models` sans la cle, recevait un 401 et traduisait tout echec en
  panne de reseau. On etait envoye corriger une adresse qui etait juste, pendant
  que la conversation fonctionnait.
- **La ruche parlait deux langues a la fois.** Le choix vivait dans un cookie, et
  la fenetre de l'application et un navigateur ouvert a cote ont chacun le leur.
  Le foyer fait foi desormais, et l'ecran de demarrage suit la langue reglee.
- **Le fond de la racine laissait voir l'hote.** Derriere la racine il n'y a pas
  de page mais la toile du navigateur ou de la fenetre: une opacite sur le fond
  general ne revelait donc rien du logiciel, et le meme theme s'affichait pale
  d'un cote et sombre de l'autre.
- **La couleur des panneaux se recopiait elle-meme** d'un theme a l'autre. Sous le
  verre, la couleur derive de sa propre composante, et la composante etait
  recalculee en relisant cette couleur: la valeur du theme precedent survivait
  jusqu'au rechargement.
- **Le verre repeignait les couleurs qui portent un sens.** Cinquante-trois
  elements peignent une couleur semantique, l'ambre d'un avertissement, le rouge
  d'une erreur, le bleu d'un acteur. Repeints en gris de panneau avec leur texte
  inchange, ils devenaient des pastilles vides.
- **Les dessins ne sont pas des surfaces.** Une abeille, la ruche qui pulse,
  l'essaim: le verre leur repeignait le fond, ce qui abime le dessin, et floutait
  derriere eux, ce qui posait un disque sombre autour de l'essaim.
- **Le feed ferme volait les clics du panneau detache.** Ferme, il se cache par une
  translation hors ecran; le decaler pour ne pas s'ouvrir par-dessus le panneau le
  sortait de sa cachette, et sa boite fantome interceptait tout.
- **La reaction de l'agent survit au rechargement.** Le marqueur etait retire du
  texte diffuse mais la copie stockee le gardait, et l'emoji ne revenait jamais
  sur la bulle.
- **Une empreinte persistee ne se calcule plus avec un algorithme non specifie**,
  dont le resultat peut changer d'une version de Rust a l'autre.
- **La recherche en memoire ne rend plus du bruit**, et deux formulaires cessent
  d'effacer ce qu'ils editent.

### Change

- La release ne porte plus qu'une archive pour l'extension Chrome, celle qu'on
  charge soi-meme. Le paquet de soumission au Chrome Web Store reste produit et
  verifie, mais hors de la release: deux archives cote a cote ne faisaient
  qu'hesiter sur celle a installer.

## [1.5.0] - 2026-09-01

Une version qui rend visible ce qui se decidait en silence. Trois pannes de
cette serie se ressemblaient: LaRuche prenait une decision correcte, ne le
disait a personne, et le symptome pointait ailleurs. Un modele de vision qui
jure ne pas voir, un fournisseur annonce en panne alors qu'il repond, un compte
de verification jetable qui commande l'instance.

### Ajoute

- **Lancer maintenant** sur les taches planifiees, dans la chronologie comme
  dans l'onglet Cron, pour les crons et pour les missions. Une tache ne se
  verifiait qu'en attendant l'heure dite: une erreur de prompt se corrigeait le
  lendemain matin. Les routes existaient, aucune vue ne les appelait.
- **Releve de la colonne A faire**: a l'echeance reglee, les taches passent dans
  Pret, les plus anciennes d'abord, et la releve de Pret les execute une par une
  avec le fournisseur de chacune. Elle ne lance rien elle-meme: promouvoir
  plutot qu'executer garde un seul chemin d'execution. Eteinte par defaut,
  cadence en heures, jours ou semaines, et un bouton pour relever tout de suite.
- **Vider le flux**, qui ne supprime rien: le flux est une vue des mutations de
  la memoire et du journal, les effacer pour nettoyer un affichage reviendrait a
  perdre l'historique. Le bouton pose une borne locale, et un bandeau dit ce qui
  est masque avec de quoi tout revoir.
- **Table ronde**: un debat se supprime, et son historique s'ouvre et se cherche
  comme celui des conversations.
- **Photo de profil**: la sienne se change en cliquant dessus, et le super-admin
  peut changer celle des autres comptes. La liste les affichait sans permettre
  d'en modifier une seule.
- **Extension**: permissions minimales a l'installation, le reste demande au
  moment de l'usage. Navigation privee refusee, politique de confidentialite,
  curseur abeille en option. La release publie deux paquets: celui qui garde sa
  `key` pour le chargement manuel, et celui qui en est debarrasse pour le
  Chrome Web Store, qui la refuse.

### Corrige

- **Un modele de vision qui jure ne pas voir.** Quand un fournisseur refuse une
  image, LaRuche cesse de lui en envoyer et lui explique qu'il n'a pas de
  vision. Le modele relayait poliment cette note, et rien nulle part ne disait
  que c'etait LaRuche qui avait retire l'image. Le marquage se journalise, le
  controle de sante le montre avec le temps restant, et un bouton rend sa vue au
  modele. Le message annoncait en plus "pour le reste de la session" quand le
  repit est de dix minutes: on redemarrait le noeud quand il suffisait
  d'attendre.
- **Les images refusees par DeepSeek.** Un message `system` voyageait en queue,
  apres le tour utilisateur portant l'image, et la requete entiere partait en
  400 avec une erreur qui parlait de JSON. Ce message en queue etait autorise
  par fournisseur, et la regle lisait le NOM: `provider: "openai"` decrit un
  dialecte, pas une maison. C'est l'adresse qui tranche desormais.
- **Un fournisseur distant annonce en panne alors qu'il repond.** La sonde de
  sante interrogeait `/v1/models` sans la cle, recevait 401 et le lisait comme
  une coupure, et elle sondait tout ce qui parle le dialecte OpenAI comme si
  c'etait un serveur local. On ne sonde plus que ce qui tourne sur la machine ou
  le reseau local.
- **Le super-admin.** C'etait le compte le plus ancien, tous roles confondus: un
  compte cree en passant pour une verification primait donc pour toujours sur le
  proprietaire de la machine, et devenait le seul intouchable de l'instance.
  L'anciennete se mesure maintenant parmi les admins.
- **La version affichee.** Les paquets etaient restes en 0.2.0 pendant que les
  releases partaient en v1.x: l'onglet Aide se croyait trois versions en retard
  sur lui-meme.
- **Les capacites MCP disparues.** Un serveur devenu injoignable laissait ses
  outils dans l'arbre de la memoire pour toujours: le balayage ne passait que si
  le registre contenait au moins un outil MCP, et zero serveur joignable veut
  dire zero outil.
- Une photo de profil doit etre une data URL d'image et non n'importe quelle
  chaine assez courte: cette valeur finit dans le `src` d'une balise, ou une
  adresse distante ferait fuiter l'adresse IP de qui affiche la liste.

## [1.4.1] - 2026-09-01

Une version de surface: la page de presentation, le wiki et l'extension. Le moteur ne bouge
presque pas, mais trois pannes de l'interface se ressemblaient toutes: le code rapportait un
etat qui n'etait pas le vrai, et l'affichage remplacait la cause par une phrase toute faite.
Le kanban, la verification de mise a jour et le glisser-deposer des cartes viennent de la.

### Ajoute

- **Compagnon abeille** dans l'extension Chrome: eteint par defaut, allume depuis le popup,
  present sur les pages visitees et retrouve la ou il etait quand on change d'onglet.
- **Page de presentation** refaite: quatorze maquettes des vraies interfaces (table ronde,
  pilotage du navigateur et du bureau, mode vocal, memoire, flux, Telegram, essaim, messagerie
  entre ruches, approbation, LaReine, watchers, capacites), un carrousel qui les fait defiler,
  et une abeille qui vit sur les deux pages: elle se pose, cligne, s'endort et reve.
- **Navigation douce** entre l'accueil et le wiki, sans rechargement.
- **Interrupteur de l'abeille** dans la barre du haut du site, retenu d'une visite a l'autre.
- **Kanban**: un bouton Lancer sur les cartes qui attendent, et le choix de la colonne des la
  creation. Une tache naissait toujours dans A faire, et seule Pret est relevee.
- Onglet **Aide** dans les reglages: version installee, verification des mises a jour, liens
  vers le wiki et le depot.
- Releve du kanban reglable, panneau mesh lisible, et une reine qu'on distingue du reste.
- **Camera**: une image de la webcam, rendue au modele.
- Un backend TTS generique, au lieu d'un par moteur.
- L'extension garde un lien ou une note dans la memoire, en un clic.
- Le transcript porte le raisonnement des modeles thinking.
- La **constitution** de la table ronde a son icone, son titre et son editeur dans l'arbre de
  la memoire, comme les autres prompts systeme. Elle s'ouvrait en noeud ordinaire, et son
  editeur aurait propose d'enregistrer le texte de l'identite a sa place.

### Corrige

- **Kanban, edition d'une tache**: les champs s'ouvraient vides. Le code relisait la SIGNATURE
  de comparaison du tableau comme si c'etait la liste des taches; l'exception etait avalee par
  un `catch` vide, et enregistrer aurait ecrase la tache avec du vide.
- **Kanban, glisser-deposer**: les cartes ne se deplacaient pas. Le glisser-deposer HTML5 ne
  se declenche pas dans la fenetre de l'application et n'existe pas au doigt; le deplacement
  est desormais suivi au pointeur, avec la colonne visee mise en evidence.
- **Verification de mise a jour**: elle annoncait "impossible de joindre GitHub" alors que le
  noeud repondait et que GitHub aussi. C'etait une faute de code dans l'affichage du resultat,
  attrapee par le filet qui remplacait toute panne par cette phrase. Elle ne se declenchait
  que lorsqu'une mise a jour existait vraiment. Le filet dit maintenant ce qu'il a attrape.
- Les liens externes de l'aide s'ouvrent dans l'application.
- Images: mises au gabarit avant l'envoi, refus d'image reconnu sous son deguisement et
  verifie avant de conclure, l'image reste visible aux tours suivants, et enregistrer un
  profil n'efface plus sa cle.
- Le micro ne s'ouvre plus au milieu de sa propre phrase.
- Le repli sur la voix du navigateur cesse d'etre silencieux.
- Une image rendue par un outil arrive enfin jusqu'au modele, apres l'observation.
- Coller une image marche, et un fichier lache sur la zone d'envoi aussi.
- Le halo anime debordait de sa pastille dans les maquettes de la page de presentation.
- **La version affichee**. Les paquets sont restes en 0.2.0 pendant que les releases
  partaient en v1.x: l'onglet Aide annoncait v0.2.0 et se croyait en retard de trois
  versions sur lui-meme. L'espace de travail passe en 1.4.1, la coque de bureau aussi.
- **Table ronde**: un debat se supprime, et l'historique s'ouvre et se cherche comme
  celui des conversations. La route de suppression existait cote noeud depuis le debut,
  l'interface n'en offrait simplement pas le chemin.
- **La constitution de la table ronde est en anglais**, comme les autres prompts systeme.
- **Les capacites MCP disparues**. Un serveur devenu injoignable laissait ses outils dans
  l'arbre de la memoire pour toujours: le balayage ne passait que si le registre
  contenait au moins un outil MCP, et zero serveur joignable veut dire zero outil. La
  memoire annoncait des capacites que le noeud n'avait plus, `capacities.mcp.computer`
  en tete, longtemps apres la suppression du serveur Python qu'il decrivait.
- **La CI**. Un test verifiait le message d'une action inconnue, mais l'outil enumerait
  les ecrans avant de lire le nom de l'action: sur une machine sans affichage il
  echouait sur les moniteurs. Le nom est verifie d'abord, ce qui est aussi la bonne
  reponse a donner a une faute de frappe. Deux avertissements clippy corriges avec.
- **Releve de la colonne A faire** (Missions / Kanban): a l'echeance reglee, les taches
  de A faire passent dans Pret, les plus anciennes d'abord, et la releve de Pret les
  execute une par une avec le fournisseur de chacune. Elle ne lance rien elle-meme:
  promouvoir plutot qu'executer garde un seul chemin d'execution, donc une seule facon
  de se tromper. Eteinte par defaut, cadence en heures, jours ou semaines, et un bouton
  pour relever tout de suite.
- Les releases ne sortent plus en brouillon: il fallait venir cliquer Publish a la main
  apres chaque tag, sans que rien ne le dise.

## [1.3.0] - 2026-08-27

Les deux outils de pilotage, `computer` et `browser`, passent de "ca marche sur les cas
simples" a "ca dit ce qu'il se passe quand ca ne marche pas". La plupart des corrections
ci-dessous portent sur des echecs SILENCIEUX: l'outil rapportait un succes et rien n'avait
eu lieu, ce qu'un modele n'a aucun moyen de detecter.

### Ajoute

- **Controle machine natif** (`computer`), en Rust, sans passer par Python: souris, clavier,
  capture multi-ecran, et surtout l'arbre d'accessibilite UI Automation, qui rend l'outil
  utilisable sans vision. Halo a l'ecran pour que l'humain voie ce qui est pilote.
- Pilotage des fenetres: deplacer, redimensionner, reduire, agrandir, restaurer, fermer.
  Les fenetres reduites sont enfin listees, et chaque fenetre dit sur quel ecran elle est.
- Detection de l'elevation (UAC). Windows filtre les entrees vers une fenetre administrateur
  en silence, sans erreur; c'est desormais annonce au lieu d'etre subi en boucle.
- Coupe-circuit clavier `Ctrl+Alt+Shift+H`, verifie a chaque caractere pendant une frappe.
- `mouse_down`/`mouse_up`, `triple_click`, `find`, `wait`, presse-papiers, `release_all`,
  et un relachement automatique de tout ce qui reste enfonce au bout d'une minute.
- **Navigateur**: pilotage du Chrome de l'utilisateur avec ses sessions ouvertes, panneau
  de page qui parle et auquel on peut repondre.
- Lecture de page a travers le shadow DOM et les iframes de meme origine.
- `overlays`: ce qui recouvre la page, bandeaux de consentement compris, avec les refs des
  boutons. Les bandeaux de consentement sont signales, jamais acceptes a la place de
  l'utilisateur.
- Vrais evenements souris: `right_click`, `double_click`, `middle_click`, `drag`.
- `upload`, `download`, `cookies` (noms et tailles, jamais les valeurs), `open_tab`,
  `dialog`, et `resize` avec emulation tactile pour verifier une mise en page responsive.
- **Table ronde**: constitution, pool de specialistes, moteur de debat, interface en direct
  avec verdict, historique et avatars.
- `web_discover`, qui trouve ce qu'un site ne lie pas, avec logs CT et plan du site.
- `web_fetch` gagne `focus` et `probe`: lire ce qu'on cherche, verifier une affirmation
  sans lire la page entiere.
- Retention des episodes: purge a la demande, ou age au-dela duquel ils s'effacent seuls.
  Le reglage part a zero, tout garder.
- Le seam d'empreinte TLS, en option et inerte par defaut, et une memoire des routes par
  lesquelles chaque hote se laisse lire.

### Corrige

- `computer`: un `ref` fait enfin ce qu'il annonce. `hover` cliquait, `middle_click` faisait
  un clic gauche, `scroll` et `left_click_drag` actionnaient l'element. Un curseur se faisait
  cliquer en son centre, donc regler au milieu de sa course.
- `browser`: `fill` sur un `<select>` levait systematiquement une exception, alors que les
  `<select>` recevaient bien un numero a la lecture.
- Les dialogues JavaScript figeaient la page jusqu'au timeout, sans que rien ne dise
  pourquoi.
- L'approbation: regarder et agir cessent de partager une approbation, et un outil atteint
  par `tool_call` est juge comme lui-meme.
- La garde en octets amputait l'agent sur un mauvais diagnostic; le mur des 80 Ko est reel.
- Cinq skills enseignaient des outils qui n'existent plus, `plan_mode` existait sans etre
  joignable, et l'index des capacites ne purgeait jamais les outils natifs retires.
- Le chat rend le markdown au fil de l'eau, le fil suit ce qui arrive sans empecher de
  lacher pour lire, et cent propositions en attente ne mangent plus la page.
- Un skill ajoute au depot arrive enfin jusqu'a l'agent au demarrage.

## [0.2.0] - 2026-04-05

### Added
- L'Essaim agent engine with ReAct loop
- 23+ built-in Abeilles (tools)
- Multi-provider LLM support (Ollama, OpenAI, Anthropic)
- Miel Protocol v0.2.0 (renamed from LAND)
- SPA unified dashboard + chat
- CLI TUI with Ratatui (WebSocket streaming)
- Telegram bot integrated in server
- RAG Knowledge Base with vector search
- Sub-agent delegation
- Parallel tool execution
- Browser control (headless Chrome)
- Dynamic plugin system
- Voice pipeline (STT/TTS)
- GPU/VRAM monitoring
- Interactive approval gating
- Cron scheduler
- MCP server support

### Changed
- LAND Protocol renamed to Miel Protocol
- All capabilities updated (Agent, Stt, Tts added)

## [0.1.0] - 2026-03-30

### Added
- Initial LaRuche node with LAND Protocol
- Ollama inference proxy
- mDNS discovery
- Basic dashboard
- CLI tool
- VS Code extension
