# impacto-rs

Portage en Rust d'[impacto](https://github.com/CommitteeOfZero/impacto) (Committee of Zero), la
réimplémentation libre du moteur de MAGES., avec un objectif précis : jouer à **STEINS;GATE 0**
(version Steam) sur Android et dans un navigateur, à partir des fichiers du jeu que l'on possède.

Aucun fichier du jeu n'est inclus ni distribué : le moteur lit les archives de `USRDIR/`.

## Principe : faire mieux qu'impacto, pas le recopier

La référence est **le comportement du jeu original** (`Game.exe` et ses données), pas impacto.
impacto sert de carte pour comprendre le moteur ; là où il est faux, approximatif, incomplet ou
bricolé, on vérifie sur le vrai jeu, on fait juste et on mesure. Chaque écart volontaire est
commenté dans le code (« impacto fait X ; le jeu fait Y, vérifié sur … »).

Écarts déjà faits :
- **Archives MPK** : sur un type de compression inconnu, impacto saute à une adresse absolue
  fausse et lit la suite de travers. Ici, l'entrée reste listée, et son ouverture est refusée
  proprement ; une archive incohérente (doublons, données hors du fichier, taille qui ne
  correspond pas) est refusée au lieu d'être lue au hasard.
- **Sprites** : l'octet de fin de tuile des `.lay`, ignoré par impacto, indique les tuiles sans
  transparence ; elles peuvent être dessinées sans mélange, ce qui coûte moins au GPU.
- **Textures DDS** : impacto les décompresse toujours sur le processeur. Ici, elles partent
  telles quelles au GPU quand il gère le BC : 4 fois moins de mémoire vidéo en BC3, 8 fois
  moins en BC1, et pas de décodage au chargement.
- **Rendu (`sg0-app`)** : un quad est une instance de 44 octets (impacto écrit 4 sommets de
  40 octets) ; les textures sont en alpha prémultiplié, sans liseré au filtrage ; les fonds
  opaques et les tuiles opaques des personnages (droits, à l'échelle 1, pleinement visibles)
  sont dessinés sans mélange ; le contour du texte est calculé par le shader en une passe.
  Les effets reprennent les shaders du jeu (`shader.mpk`) : fondu par masque, monochrome,
  inversion. Les personnages suivent `Game.exe` (8 emplacements, couches 0 à 100, ordre des
  états du `.lay`, rotations et échelle de 0x43D920) et non impacto ; les masques de
  `mask.mpk` se chargent au premier fondu qui les utilise. L'image suit la liste de dessin
  des threads comme `Game.exe` (0x48BE50) ; les cibles de rendu des menus (8 Mo chacune) sont
  créées la première fois qu'un menu dessine dedans, et non toutes au démarrage.
- **Paquet web** : les entrées qui se compressent bien (scripts, DDS) ont une copie gzip que
  le serveur envoie telle quelle ; les fichiers de démarrage passent de 29 à 6 Mo, et le
  démarrage à 40 ms et 50 Mbit/s de 6,5 à 3,3 s.
- **Machine virtuelle SC3**, vérifiée contre `Game.exe` (chaque écart porte l'adresse qui le
  justifie dans le code) : 525 appels conditionnels (`FlagOnCall`) qu'impacto ignorait,
  l'ordre d'exécution des threads (priorité signée décroissante, pas un tri à bulles non
  signé), la disposition des enregistrements de thread, le résultat des affectations, la table
  de sinus, le `rand()` et les chargements de scripts du jeu. Là où le jeu boucle ou lit
  n'importe quoi, le moteur renvoie une erreur claire avec le script et l'adresse.
- **Son** (`sg0-audio`), relu dans `Game.exe` (mise à jour par image en 0x487a50) : dix
  canaux comme le jeu (3 effets, 3 voix, la voix du journal, 3 musiques) ; impacto en ajoute
  quatre pour des « effets système » que la version PC n'a pas (`SSEplay` y est vide).
  Volumes entiers du jeu (réglages 0 à 128, scripts 0 à 100, gain linéaire `volume / 128`,
  musique pondérée à moitié et baissée à 85 % sous une voix), fondus comptés en images (16
  par défaut, `$W[2190]` et `$W[2191]` sinon) et non en secondes comme impacto, fondu
  enchaîné entre deux canaux de musique, nouvelle réplique qui coupe la voix précédente en
  une image. `wavtable.dat` n'est pas une table d'effets mais la synchronisation labiale des
  14 847 voix (4 ouvertures de bouche par sixième de seconde), lue sans déborder là où le jeu
  lit la voix suivante.
- **Menus** (`sg0-menus`) : impacto n'a aucun menu de SG0 ; ceux-ci sont portés fonction par
  fonction depuis `Game.exe` (écran titre, menu système, boîtes de message), avec ses
  rectangles, ses compteurs d'images, ses modes de mélange (l'emblème et les boutons
  s'ajoutent à l'écran) et ses bizarreries (pas de son natif : le jeu appelle une fonction
  vide, les scripts jouent les sons). Le texte système prend ses largeurs dans la table du
  jeu, pas dans l'encre des glyphes, et celles du patch français pour les lettres qu'il
  ajoute (le jeu y laisse une case pleine, que la DLL du patch corrige en mémoire). Écarts : un toucher ouvre l'élément touché du menu
  système (le jeu lirait l'élément survolé avant) ; le moniteur du menu système est dessiné
  directement à l'échelle au lieu de passer par une cible de rendu.
  Quelques écrans changent de mise en page en japonais ; le jeu Steam démarre en anglais
  (`launcher.exe EN`), le patch français aussi, et c'est la mise en page anglaise qui sert.
  Bonus : là où le jeu boucle sans fin (lecture aléatoire quand un seul morceau a été entendu)
  le morceau est rejoué ; les octets « morceau entendu » que le jeu recopie dans les données
  système avant de les lire sont lus à travers la même correspondance, sans les écrire.
- **Vidéos** (`sg0-movies`), relues dans `Game.exe` (0x47DB70, 0x4B23F0) : un numéro de
  vidéo désigne une entrée de la table du jeu (0xDCF998, 38 places dont 33 occupées), pas
  le n-ième fichier du dossier ; une place vide ne joue rien. Les images que voient les
  scripts sont comptées comme le jeu les compte : en millisecondes avec une fréquence
  entière (29,97 images/s y valent 29), ramenées à 30 images/s ; la dernière image n'est
  jamais montrée. Le volume suit le réglage des vidéos (la moitié du niveau du fichier par
  défaut). Trois vidéos ont une couche alpha et bouclent par-dessus la scène ; elles gardent
  leur transparence, rangée sous l'image dans le MP4.

## Compiler

Sous Windows (Git Bash), passer par `./x.sh`, qui donne à cargo l'éditeur de liens MSVC :

```sh
./x.sh test --workspace
./x.sh build --release
```

### Convertir les vidéos

FFmpeg ne sait pas décoder la vidéo Bink 2 : `sg0-movie-convert` charge le décodeur du jeu
(`bink2w32_sg0fr.dll`, sinon `bink2w32.dll`, pris dans le dossier du jeu et jamais copié),
lui fait décoder chaque image et la passe directement à FFmpeg, qui encode en H.264 sur le
processeur (libx264) et reprend le son du `.bk2`. Le décodeur est en 32 bits, l'outil aussi :

```sh
./x.sh build --release --target i686-pc-windows-msvc -p sg0-movie-convert
target/i686-pc-windows-msvc/release/sg0-movie-convert "<dossier du jeu>" <paquet> [intro op...]
```

Les vidéos entrent dans le paquet web comme l'archive `movie` (voir `sg0-movies`) ; une
vidéo déjà convertie est gardée, sauf avec `--force`. Mesuré : les 33 vidéos en 10 min 38 s
(libx264 sur 8 fils, de 11 à 108 images/s), 1,28 Go dans le paquet, le convertisseur restant
à 24 Mo de mémoire. Le débit est plafonné à 25 Mbit/s : le bruit télévisé de `imv006` en
demanderait 112, trop pour un téléphone, pour une image qui ne change pas à l'œil.

## Outil `sg0`

```sh
sg0 list    <archive.mpk>                      # liste les fichiers d'une archive
sg0 extract <archive.mpk> <dossier> [noms...]  # extrait tout, ou les fichiers nommés
sg0 verify  <USRDIR>                           # décompresse tout et vérifie les tailles
```

## Ce que contient SG0 (Steam)

| Archive | Fichiers | Contenu |
|---|---|---|
| `script.mpk` | 178 | scripts SC3 (`.scx`) |
| `bg.mpk`, `mask.mpk` | 709, 20 | images PNG |
| `chara.mpk` | 769 + 769 | sprites PNG et leur disposition (`.lay`) |
| `system.mpk` | 30 + 1 | interface et polices en DDS (DXT1, DXT5), `wavtable.dat` |
| `bgm.mpk`, `se.mpk`, `voice.mpk` | 73, 299, 14 847 | audio Ogg Vorbis |
| `shader.mpk`, `mgsshader.mpk` | 119, 29 | shaders Cg pour Direct3D 9 : inutilisables, à réécrire |
| `movie/` | 33 | vidéos Bink 2 (`.bk2`), converties en MP4 par `sg0-movie-convert` |

## Feuille de route

1. **Archives MPK** : fait (`impacto-io`), vérifié sur les 17 845 fichiers du jeu.
2. **Machine virtuelle SC3** : fait (`impacto-vm`, outil `sg0-script`), la route se joue sans
   fenêtre jusqu'au bout. Reste à vérifier contre `Game.exe` : téléphone, sauvegardes, menus.
3. **Ressources** : fait (`impacto-assets`, `sg0-assets`) : PNG, `.lay`, DDS (BC brut au GPU
   qui le gère, décodé en RGBA sur Mali), Ogg Vorbis.
4. **Son** : fait (`sg0-audio`) : mixeur sans allocation ni verrou dans le rappel audio,
   décodage en flux sur un fil à part (seul l'Ogg compressé reste en mémoire), boucles
   `LOOPSTART` à l'échantillon près, rééchantillonnage cubique ; sortie WASAPI (PC), AAudio
   (Android), `AudioWorklet` sur le web. Branché dans `sg0-app` : musique, effets, voix des
   répliques et bouches qui suivent `wavtable.dat` ; sur le web, le son démarre au premier
   clic ou à la première touche.
5. **Rendu 2D** avec wgpu (Vulkan sur Android, Direct3D 12 ou Vulkan sur PC), fenêtre et
   entrées avec winit.
6. **Interface de SG0** : boîte de dialogue, historique, sauvegardes, menus, téléphone.
   Menus (`sg0-menus`) : écran titre, menu système, boîtes de message, sauvegarde,
   chargement, options, historique, aide, TIPS, liste des fins et bonus (galerie CG, musiques,
   vidéos) faits ;
   téléphone en cours (combinés, accueil, contacts, messages RINE, options : fonds d'écran et sonneries, Amadeus, appels entrants, conversations RINE, écrans réservés au script et widget de la scène). `cargo run --release -p sg0-menus
   --example shots -- <USRDIR> <dossier>` les dessine en PNG sans fenêtre.
   Branchés dans `sg0-app` (le jeu démarre sur le vrai écran titre, au clavier, à la souris
   ou au doigt) : écran titre, menu système (son moniteur montre l'image du jeu dessinée
   dessous, comme la cible 8 du jeu) ; les autres suivent un par un. Les sauvegardes sont
   gardées par l'hôte, un fichier par emplacement : `%APPDATA%\impacto-rs\sg0\save` sur PC,
   `files/save` à côté de `USRDIR` sur Android, IndexedDB sur le web.
7. **Android** : APK arm64 (`cargo-ndk`), commandes tactiles, données dans le stockage de l'appli.
8. **Vidéos** : conversion des `.bk2` en MP4 (H.264, AAC) faite, avec le décodeur du jeu ;
   table des vidéos, modes et comptage des images du jeu dans `sg0-movies`. Reste la
   lecture dans `sg0-app`.

## Licence

ISC, comme impacto. Voir [LICENSE](LICENSE).
