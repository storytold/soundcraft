<p align="center">
  <img src="docs/images/banniere.jpg" alt="Orion Studio" width="100%">
</p>

<h1 align="center">Orion-Studio</h1>

<p align="center">
  <b>Le studio d'enregistrement libre, en français, qui réunit tout dans une seule application :<br>
  enregistrement, montage, MIDI, partition, mixage et traitement du son.</b>
</p>

<p align="center">
  <img alt="Windows 10 et 11" src="https://img.shields.io/badge/Windows-10%20%7C%2011-2f6fb5">
  <img alt="Écrit en Rust" src="https://img.shields.io/badge/Rust-natif-b5562f">
  <img alt="Plug-ins VST3 et CLAP" src="https://img.shields.io/badge/plug--ins-VST3%20%7C%20CLAP-3f8f6b">
  <img alt="ASIO et WASAPI" src="https://img.shields.io/badge/audio-ASIO%20%7C%20WASAPI-7a4fb0">
  <img alt="Code ouvert" src="https://img.shields.io/badge/code-ouvert-555555">
</p>

<p align="center">
  <a href="#en-images">En images</a> ·
  <a href="#ce-quil-sait-faire">Fonctions</a> ·
  <a href="#installer">Installer</a> ·
  <a href="#premiers-pas">Premiers pas</a> ·
  <a href="#où-en-est-le-projet">État du projet</a> ·
  <a href="#licence-et-crédits">Licence</a>
</p>

<p align="center">
  <img src="docs/images/edition.png" width="100%" alt="La fenêtre d'édition : neuf pistes audio et MIDI, règles, marqueurs, transport et liste des clips">
  <br>
  <sub>La fenêtre d'édition, avec le morceau de démonstration livré dans l'application.</sub>
</p>

## Pourquoi Orion-Studio

- **Tout est sous la main.** Un éditeur MIDI complet, un éditeur audio, un éditeur spectral, un éditeur de partition, une
  console et des effets, sans rien acheter à côté.
- **Une méthode de travail connue.** Une fenêtre pour monter, une autre pour mixer, des modes d'édition, des listes de
  lecture, des emplacements mémoire : les habitudes des studios professionnels, avec leurs mots français.
- **Rapide et léger.** Écrit en Rust, sans moteur web. Les pistes se répartissent sur les cœurs du processeur, pour laisser
  la puissance au son.
- **Local.** Pas de compte, pas d'abonnement, pas de service en ligne. L'application ne va sur Internet que pour
  chercher une mise à jour à votre demande, et télécharger une fois les modèles de démixage et de transcription si vous vous
  en servez.

## En images

<table>
  <tr>
    <td width="50%"><img src="docs/images/console.png" alt="La console : tranches avec préampli, inserts, départs, faders et vumètres"></td>
    <td width="50%"><img src="docs/images/editeur-midi.png" alt="L'éditeur MIDI : notes, vélocités, gammes et accords"></td>
  </tr>
  <tr>
    <td><b>Console.</b> Préampli, inserts et départs sur chaque tranche, groupes, auxiliaires, VCA. Un clic sur le nom d'un insert l'active ou le coupe. Elle peut passer sur un deuxième écran.</td>
    <td><b>Éditeur MIDI.</b> Gammes, accords en un clic, humanisation, gabarits de groove, contrôleurs, grille de batterie, plusieurs clips dans la même fenêtre.</td>
  </tr>
  <tr>
    <td><img src="docs/images/editeur-audio.png" alt="L'éditeur audio : forme d'onde, attaques détectées, quantification"></td>
    <td><img src="docs/images/editeur-spectral.jpg" alt="L'éditeur spectral : les fréquences d'une basse au fil du temps"></td>
  </tr>
  <tr>
    <td><b>Éditeur audio.</b> Couper, copier, corriger le niveau, étirer sans abîmer les attaques, caler sur la grille, détecter le tempo.</td>
    <td><b>Éditeur spectral.</b> Effacer, atténuer, réparer ou extraire un bruit directement dans l'image du son.</td>
  </tr>
  <tr>
    <td><img src="docs/images/partition.png" alt="L'éditeur de partition : deux portées gravées"></td>
    <td><img src="docs/images/guitare.jpg" alt="Orion Guitar : une chaîne d'effets avec ampli et baffle"></td>
  </tr>
  <tr>
    <td><b>Partition.</b> Écriture à la souris et au clavier, gravure soignée, curseur de lecture, export PDF et MusicXML.</td>
    <td><b>Orion Guitar.</b> Pédales, amplis, baffles et accordeur pour la guitare et la basse.</td>
  </tr>
  <tr>
    <td colspan="2" align="center"><img src="docs/images/daft-mug.jpg" width="75%" alt="Daft Mug : seize pads et leurs réglages"></td>
  </tr>
  <tr>
    <td colspan="2"><b>Daft Mug.</b> Un sampler à seize pads intégré : glissez un son sur un pad et jouez. Les sons sont gardés avec la session.</td>
  </tr>
</table>

## Ce qu'il sait faire

| | |
|---|---|
| **Enregistrer** | Punch à la volée, punch de piste, pré et post-roll, enregistrement en boucle avec une liste de lecture par prise, écoute à travers la tranche, sauvegarde automatique |
| **Monter** | Modes Shuffle, Slip, Spot et Grille, aimant, fondus, gain de clip, détection des silences, édition en couches, annulation de tout |
| **Séparer** | Démixage d'un morceau en pistes (voix, batterie, basse…) calculé sur votre ordinateur, transcription des paroles en texte ou en sous-titres, mélodie convertie en notes MIDI |
| **Tempo** | Carte de tempo et de mesures, détection du tempo, étirement rythmique, monophonique ou polyphonique, renumérotation des mesures |
| **Mixer** | Automation de tous les réglages, groupes, auxiliaires, départs pré ou post, compensation de retard, solo AFL et PFL, coloration de console |
| **Mesurer** | Vumètres de piste et général, LUFS momentané, court terme et intégré, LRA, True Peak |
| **Effets intégrés** | Égaliseurs, dynamique, réverbérations, delays, modulations, saturation, hauteur, et plus encore |
| **Plug-ins** | VST3 et CLAP, avec sidechain et ARA 2 |
| **Matériel externe** | RELAY insère un appareil réel (compresseur, réverbération…) dans une piste et mesure le retard tout seul |
| **Surfaces de contrôle** | Protocole Mackie Control |
| **Fichiers** | WAV, AIFF et FLAC en lecture et en écriture ; MP3, Ogg, AAC et ALAC en lecture ; MIDI, AAF et OMF, MusicXML |

## Installer

### Avec une version prête à l'emploi

1. Ouvrez la page des [versions](https://github.com/declic29/ORION-STUDIO/releases) et téléchargez
   `Orion-Studio-…-windows-x64.zip`. Si la page est vide, aucune version n'est encore publiée : passez par le code source,
   ci-dessous.
2. Décompressez-le dans un dossier à vous, par exemple `Documents\Orion-Studio`, et non dans `Program Files`.
3. Lancez `Orion-Studio.exe`. Le programme n'est pas signé : Windows affiche un avertissement au premier lancement.

Les versions suivantes s'installent depuis l'application : **Orion-Studio › À propos d'Orion-Studio › Rechercher des mises à
jour**.

### Depuis le code source

Il faut [Rust](https://rustup.rs), les outils C++ de Visual Studio et, pour l'ASIO, [LLVM](https://releases.llvm.org).

```powershell
git clone https://github.com/declic29/ORION-STUDIO
cd ORION-STUDIO
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
cargo run --release -p soundcraft --features asio
```

La première construction est longue ; les suivantes sont bien plus rapides. Le code se construit aussi sous Linux, avec les
en-têtes d'ALSA (`libasound2-dev`) et sans `--features asio`.

## Premiers pas

1. **Choisissez votre carte son** dans **Configuration › Moteur de lecture**.
2. **Créez une session** depuis le tableau de bord, puis des pistes avec **Piste › Nouveau…**.
3. **Glissez un fichier audio** dans la fenêtre, ou armez une piste et enregistrez.
4. **Passez à la console** avec le bouton en haut à gauche, puis cliquez sur une case d'insert pour choisir un effet.
5. **Exportez** avec **Fichier › Bounce du mixage…**.

| Touche | Action |
|---|---|
| <kbd>Espace</kbd> | Lecture, arrêt |
| <kbd>Ctrl</kbd> + <kbd>=</kbd> | Passer du montage à la console |
| <kbd>F1</kbd> à <kbd>F4</kbd> | Modes d'édition |
| <kbd>F5</kbd> à <kbd>F9</kbd> | Outils |
| <kbd>Ctrl</kbd> + <kbd>E</kbd> | Séparer le clip |
| <kbd>Entrée</kbd> | Poser un marqueur |

Toutes les touches se voient et se changent dans **Configuration › Raccourcis clavier**.

## Où en est le projet

Orion-Studio est **en développement actif**. Le parcours complet fonctionne : enregistrer, monter, mixer, exporter. Des
milliers de tests automatiques vérifient le code. Il est développé et utilisé sous Windows ; les autres systèmes sont bien
moins essayés. Gardez une copie de vos sessions importantes.

Un problème, une idée ? Ouvrez une [*issue*](https://github.com/declic29/ORION-STUDIO/issues), avec si possible le journal
`%APPDATA%\Orion-Studio\logs\soundcraft.log`.

| Pour aller plus loin | |
|---|---|
| [Publier une version et mettre à jour](docs/mises-a-jour.md) | [Éditeur MIDI](docs/midi-editor.md) |
| [Plug-ins](docs/plug-ins.md) | [Éditeur audio](docs/audio-editor.md) |
| [RELAY et le matériel externe](docs/relay.md) | [Éditeur spectral](docs/spectral-editor.md) |
| [Surfaces de contrôle](docs/control-surfaces.md) | [Démixage](docs/demixage.md) |
| [Guide technique et ligne de commande](docs/technical-guide.md) | [Architecture](docs/architecture.md) |

## Licence et crédits

Orion-Studio est une version modifiée de [SoundCraft](https://github.com/storytold/soundcraft), de l'équipe ArtCraft et de ses
contributeurs. C'est un projet indépendant, qu'ils n'ont ni réalisé, ni approuvé. Les fichiers du programme et des sessions
gardent les noms `soundcraft` et `.scraft`.

- **Le code de base** est sous licence [MIT](LICENSE-MIT) ou [Apache-2.0](LICENSE-APACHE), au choix.
- **Deux parties ont leur propre licence** : [Orion Guitar](crates/guitar), tirée de Soundshed Guitar, est sous AGPL-3.0, et le
  [préampli](crates/valvra), tiré de Valvra, sous GPL-3.0. L'application construite avec elles se distribue donc, dans son
  ensemble, sous AGPL-3.0, avec son code source.
- **La gravure des partitions** vient de [Verovio](https://github.com/rism-digital/verovio) (LGPL-3.0).

Les auteurs et les licences de tout le reste sont dans [ATTRIBUTION.md](ATTRIBUTION.md) et [NOTICE](NOTICE). VST et ASIO sont
des marques de Steinberg Media Technologies GmbH. ARA est une marque de Celemony Software GmbH.

---

<sub><b>In English:</b> Orion-Studio is an open-source digital audio workstation for Windows, written in Rust and based on
SoundCraft. Its interface is in French first and also available in English. See the
<a href="docs/technical-guide.md">technical guide</a> to build and script it.</sub>
