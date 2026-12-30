# Publier une version d'Orion-Studio

Orion-Studio › À propos d'Orion-Studio › **Rechercher des mises à jour** lit les *Releases* du dépôt
`declic29/ORION-STUDIO`. Une version plus récente est proposée avec ses notes ; elle est téléchargée, comparée à la somme
SHA-256 donnée par GitHub, puis mise en place à la fermeture de l'application, qui redémarre ensuite. Rien n'est demandé à
Internet sans clic. Réglages, sessions et plug-ins ne sont pas touchés.

## Publier

Une fois : sur GitHub, onglet **Actions**, accepter l'exécution des *workflows* si la page le demande.

Pour chaque version, depuis le dossier du projet, avec un numéro plus grand que le précédent :

```powershell
git push origin developpement
git tag v0.22.0
git push origin v0.22.0
```

L'étiquette lance `.github/workflows/orion-publier.yml` : Windows y construit l'application avec ASIO et publie
`Orion-Studio-0.22.0-windows-x64.zip`. Les notes se modifient ensuite dans la page de la version.

## Installer la première fois

Télécharger le zip de la version, le décompresser dans un dossier où l'on peut écrire (pas `Program Files`) et lancer
`Orion-Studio.exe`. C'est cette copie qui se met à jour seule. Celle que lance `cargo run` ne se remplace pas : la fenêtre
lui propose la page de téléchargement.

## Les plug-ins

Le dossier `plug-ins` n'est pas dans le dépôt : la version construite par GitHub ne le contient pas, et une mise à jour
laisse en place celui qui est à côté de l'application. Pour une première installation, le copier à côté de
`Orion-Studio.exe`. Ou construire le zip sur le PC qui a ce dossier, puis l'ajouter à la main à la page de la version :

```powershell
.\packaging\windows\orion.ps1 -Version 0.22.0
```

## À savoir

- Le programme n'est pas signé : Windows affiche un avertissement au premier lancement d'une copie téléchargée.
- L'application contient du code GPL-3.0 et AGPL-3.0 (préampli, guitare) : une version distribuée doit rester accompagnée
  de son code source, ce que fait le dépôt public.
