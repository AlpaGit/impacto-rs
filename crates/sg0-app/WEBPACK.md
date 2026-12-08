# Paquet web de STEINS;GATE 0

La version web lit le jeu depuis un **paquet** : chaque fichier de chaque archive `.mpk`
devient un fichier à part, servi par n'importe quel serveur statique et chargé à la demande.
Le paquet contient les fichiers du jeu de l'utilisateur : il reste sur son serveur personnel,
il n'est jamais publié ni commité.

## Préparer un paquet

```sh
sg0-app pack <USRDIR> <dossier-du-paquet> [archive...]
```

Sans nom d'archive, toutes les archives `.mpk` de `USRDIR` sont empaquetées ; avec des noms
(`bg system`), seulement celles-là, et les autres archives déjà présentes dans le paquet sont
gardées. La commande est incrémentale : un fichier déjà présent (même contenu, donc même nom)
n'est pas réécrit. Chaque fichier est écrit sous un nom temporaire puis renommé, si bien
qu'un paquet en cours de mise à jour reste cohérent.

### Surcouches de langues (`--lang`)

Plusieurs langues (par exemple anglais d'origine et patch français) peuvent coexister dans le
même paquet en partageant plus de 99 % des fichiers (`bg`, `chara`, `voice`, `bgm`, `se`,
`movie`...) :

```sh
sg0-app pack --lang fr <USRDIR-fr> <dossier-du-paquet>
sg0-app pack --lang en <USRDIR-en> <dossier-du-paquet>
```

Avec `--lang <code>` (et en option `--label <NOM>`), sans noms d'archives explicites, la
commande n'empaquette que les archives présentes parmi `script`, `system` et `manual`. Les
entrées identiques entre langues sont dédupliquées par leur empreinte XXH3-128 dans les mêmes
dossiers `<archive>/`, et le manifeste enregistre chaque surcouche sans toucher aux archives
de base :

```text
sg0-pack 1
bg bg/index-00e6b1705bf58fef17bdc634a2246a77.txt
script script/index-1111...txt
system system/index-2222...txt
lang.en ENGLISH
lang.en.script script/index-aaaa...txt
lang.en.system system/index-bbbb...txt
lang.fr FRANCAIS
lang.fr.script script/index-1111...txt
lang.fr.system system/index-2222...txt
```

Lorsque le manifeste déclare au moins deux langues, la page 0 des Options affiche la ligne
`LANGUE / LANGUAGE` ; changer de langue recharge `script`, `system` et `manual` à chaud en
gardant les sauvegardes compatibles, et mémorise le choix (`localStorage` sur le web,
`language.txt` à côté des sauvegardes sur PC et Android). La langue dont l'index `script`
correspond à l'archive `script` de base sert de langue par défaut au premier lancement.

Sur PC et Android avec un `USRDIR` local, on obtient le même sélecteur en plaçant des
dossiers `USRDIR/lang/<code>/` contenant uniquement les `.mpk` de la langue (`script.mpk`,
`system.mpk` et éventuellement `manual.mpk`, plus un fichier `label.txt` facultatif).

### Pistes de voix multi-langues (`--voice-lang`)

De manière indépendante de la langue du texte, plusieurs pistes vocales (par exemple VO japonaise
et doublage français) peuvent coexister dans le même paquet :

```sh
sg0-app pack --voice-lang jp --label JAPONAIS <voice-jp.mpk> <dossier-du-paquet>
sg0-app pack --voice-lang fr --label FRANCAIS <voice-fr.mpk> <dossier-du-paquet>
# Avec voix supplémentaires (dialogues non doublés et narration via _extra_voices.tsv + <id>.ogg) :
sg0-app pack --voice-lang fr_all --label "FR TOUT" --extra-voices <dossier-extra> <voice-fr.mpk> <dossier-du-paquet>
# Pour définir une piste comme voix par défaut du paquet de base :
sg0-app pack --extra-voices <dossier-extra> <voice-fr.mpk> <dossier-du-paquet> voice
```

`--voice-lang <code>` (incompatible avec `--lang`) accepte soit un dossier `USRDIR` contenant
`voice.mpk`, soit directement le chemin d'un fichier `.mpk`. L'option facultative
`--extra-voices <dossier>` fusionne dans l'archive `voice` la table `_extra_voices.tsv` (à
l'identifiant réservé `19999`, précompressée `.gz`) et les fichiers `<id>.ogg` supplémentaires
(`20000+`), dédupliqués par XXH3-128 dans `voice/`. Les fichiers `.ogg` sont stockés dans
`voice/`, et le manifeste ajoute :

```text
voice.fr FRANCAIS
voice.fr.voice voice/index-cccc...txt
voice.jp JAPONAIS
voice.jp.voice voice/index-dddd...txt
```

Dès que deux pistes vocales ou plus sont présentes, la page 0 des Options affiche la ligne
`VOIX / VOICE` sous `LANGUE / LANGUAGE` ; changer de voix coupe immédiatement les répliques en
cours sans interrompre la musique ni recharger les scripts, et mémorise le choix (`sg0-voice`
dans `localStorage` ou `?voice=<code>` sur le web, `voice_language.txt` ou `--voice-lang <code>`
sur PC et Android). La piste dont l'index correspond à l'archive `voice` de base est sélectionnée
par défaut. En local sans paquet web, placez les archives sous `USRDIR/voice_lang/<code>/voice.mpk`
(avec `label.txt` facultatif).

## Format (version 1)

```text
<paquet>/
  manifest.txt                              seul fichier modifiable
  <archive>/index-<hash>.txt                index de l'archive, immuable
  <archive>/<hash>.<ext>                    une entrée, immuable
  <archive>/<hash>.<ext>.gz                 sa copie gzip, facultative
  favicon.ico, favicon.png                  icône du jeu, facultative
```

L'icône de la page vient du `Game.exe` de l'utilisateur, jamais de ce dépôt :
`python tools/extract-icon.py <dossier-du-jeu> <dossier-du-paquet>` l'écrit dans le paquet.

- `<archive>` est le nom du `.mpk` sans extension, en minuscules (`bg`, `system`, `voice`...),
  ou `movie` pour les vidéos converties par `sg0-movie-convert` (les 33 fichiers `.bk2`,
  indexés par leur numéro dans la table de `Game.exe`, voir `sg0-movies`).
- `<hash>` est le XXH3 128 bits du contenu du fichier, en 32 chiffres hexadécimaux
  minuscules. Un nom désigne donc toujours le même contenu : ces fichiers peuvent être mis en
  cache pour toujours (`Cache-Control: immutable`), et deux entrées identiques n'en font
  qu'un.
- `<ext>` est l'extension de l'entrée en minuscules (`png`, `ogg`, `scx`...), ou `bin` si
  elle n'est pas courte et alphanumérique ; elle ne sert qu'aux types MIME et à la lecture
  humaine.
- `<hash>.<ext>.gz` est la même entrée compressée en gzip, écrite seulement quand elle gagne
  au moins un dixième (jamais pour PNG ni Ogg, déjà compressés). Le lecteur ne la demande
  jamais : c'est le serveur qui l'envoie à la place de l'entrée, avec
  `Content-Encoding: gzip`, et le navigateur la décode au passage. Les fichiers de démarrage
  (scripts, police, fenêtre de texte) passent ainsi de 29 à 6 Mo.
- Tous les noms de fichiers sont « simples » : minuscules, chiffres, `-`, `_` et `.`, sans
  point initial. Le lecteur refuse tout autre chemin, rien ne peut pointer hors du paquet.

### `manifest.txt`

Texte UTF-8, une ligne par archive (triées par nom), suivie des éventuelles surcouches de
langues (`lang.<code> <libellé>` et `lang.<code>.<archive> <archive/index-<hash>.txt>`) et de
voix (`voice.<code> <libellé>` et `voice.<code>.<archive> <archive/index-<hash>.txt>`) :

```text
sg0-pack 1
bg bg/index-00e6b1705bf58fef17bdc634a2246a77.txt
system system/index-ef1fee0f96e95b166e10af6e804ca243.txt
```

C'est le seul fichier qui change d'une préparation à l'autre : le client le recharge à chaque
démarrage (`cache: "no-cache"`), et le service worker le garde pour le hors-ligne.

### Index d'une archive

Texte UTF-8, une ligne par entrée, **triées par id strictement croissant** (le client y
cherche par dichotomie), champs séparés par des tabulations :

```text
sg0-pack-index 1
<id>	<taille>	<format>	<fichier>	<nom>
0	2875127	orig	8cdce2dfa23117d423f11735bc88a8d6.png	BG01A.png
```

| Champ | Sens |
|---|---|
| `id` | identifiant de l'entrée dans l'archive, celui des scripts du jeu (`u32`) |
| `taille` | octets du fichier du paquet |
| `format` | encodage du fichier (voir ci-dessous) |
| `fichier` | nom du fichier dans le dossier de l'archive |
| `nom` | nom de l'entrée dans le `.mpk` ; dernier champ, il peut contenir des espaces |

### Formats

| Format | Contenu |
|---|---|
| `orig` | les octets de l'entrée tels que le jeu les a, après décompression MPK |
| `mp4` | vidéo MP4 H.264 4:2:0 (BT.709, plage limitée) à la cadence du Bink, AAC 48 kHz stéréo si la vidéo a du son, `moov` en tête (`-movflags +faststart`) |
| `mp4-alpha` | comme `mp4`, deux fois plus haut : l'image droite en haut, son canal alpha en niveaux de gris en bas (`imv005` à `imv007`) |

Le champ `format` permet un encodage différent par entrée : un réencodage plus léger
(WebP, textures GPU ASTC ou ETC2...) ajoutera ses propres valeurs, avec des mesures. Un
lecteur qui ne connaît pas un format garde l'entrée dans l'index et refuse seulement de la
lire, avec un message qui le dit.

## Servir le paquet

N'importe quel serveur statique convient. La page cherche le paquet à `./pack/` sur le
même serveur, ou à l'adresse donnée par `?pack=<url>`. Un paquet sur une autre origine doit
envoyer les en-têtes CORS (et `Cross-Origin-Resource-Policy` si la page est isolée).

```sh
web/build.sh                                  # construit target/web
python web/serve.py --pack <dossier-du-paquet>  # http://127.0.0.1:8080/
```

`tools/live-server.py --pack <dossier-du-paquet>` sert de la même façon la dernière version
construite de la branche suivie.

Les deux envoient la copie `.gz` d'une entrée quand elle existe et que le navigateur accepte
gzip, et répondent aux requêtes par plages d'octets (`Range` / `206 Partial Content`) dont
`<video>` a besoin pour streamer les vidéos. Un autre serveur fait de même avec sa fonction de
fichiers précompressés (`gzip_static on;` pour nginx, `file_server { precompressed gzip }` pour
Caddy) et les plages d'octets activées (elles le sont par défaut sur nginx et Caddy). Sans
précompression, le jeu marche aussi, il télécharge seulement plus.

Les versions natives (PC et Android) lisent aussi ce paquet en HTTP(S) avec un cache disque
persistant (`pack-cache/`, hors-ligne une fois téléchargé) : `sg0-app https://<hôte>/pack/`
sur PC, et sur Android via `files/pack_url.txt` (ou la variable de build `SG0_PACK_URL`,
jamais inscrite dans le dépôt).
