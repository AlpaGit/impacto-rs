# impacto-rs

Portage en Rust d'[impacto](https://github.com/CommitteeOfZero/impacto) (Committee of Zero), la
réimplémentation libre du moteur de MAGES., avec un objectif précis : jouer à **STEINS;GATE 0**
(version Steam) sur Android, à partir des fichiers du jeu que l'on possède.

Aucun fichier du jeu n'est inclus ni distribué : le moteur lit les archives de `USRDIR/`.

## Compiler

Sous Windows (Git Bash), passer par `./x.sh`, qui donne à cargo l'éditeur de liens MSVC :

```sh
./x.sh test --workspace
./x.sh build --release
```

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
| `movie/` | 33 | vidéos Bink 2 (`.bk2`) : à convertir sur PC |

## Feuille de route

1. **Archives MPK** : fait (`impacto-io`), vérifié sur les 17 845 fichiers du jeu.
2. **Machine virtuelle SC3** : lecture des scripts, jeu d'instructions de SG0 (proche de celui
   de Chaos;Child dans impacto).
3. **Ressources** : PNG, `.lay`, DDS (décodés en RGBA, le GPU Mali ne lit pas le DXT), Ogg.
4. **Rendu 2D** avec wgpu (Vulkan sur Android, Direct3D 12 ou Vulkan sur PC), fenêtre et
   entrées avec winit.
5. **Interface de SG0** : boîte de dialogue, historique, sauvegardes, menus, téléphone.
6. **Android** : APK arm64 (`cargo-ndk`), commandes tactiles, données dans le stockage de l'appli.
7. **Vidéos** : conversion des `.bk2` en un format libre, puis lecture.

## Licence

ISC, comme impacto. Voir [LICENSE](LICENSE).
