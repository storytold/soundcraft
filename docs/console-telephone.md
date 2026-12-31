# Console sur téléphone

Orion-Studio peut afficher sa console dans le navigateur d'un téléphone ou d'une tablette relié au même Wi-Fi. Il n'y a rien à installer,
et le son reste sur l'ordinateur.

<img src="images/telephone.png" width="300" alt="La console dans un téléphone : quatre pistes et le master, avec faders, vumètres et transport">

## Connecter un téléphone

1. Ouvrez **Configuration › Console sur téléphone** et cochez **Autoriser les téléphones du réseau local**.
2. Si Windows demande une autorisation, acceptez pour les **réseaux privés**.
3. Visez le QR code avec l'appareil photo du téléphone et ouvrez le lien.

Le téléphone reste jumelé : il suffit ensuite de rouvrir la page. « Sur l'écran d'accueil » (iPhone) ou « Ajouter à l'écran d'accueil »
(Android) lui donne une icône. Sur iPhone, cette icône peut redemander un code la première fois.

## Mixer

- Faders : glissez de haut en bas, avec plusieurs doigts si vous voulez. Un double appui remet à 0 dB.
- **M**, **S** et le rond : muet, solo et armement.
- Touchez le nom d'une piste pour son panoramique, ses inserts (allumés ou éteints) et le niveau de ses départs.
- Glissez de côté pour voir les autres pistes ; le master reste visible à droite.
- En haut : retour au début, arrêt, lecture, enregistrement.

Les mouvements s'annulent et s'écrivent en automation comme ceux de la souris.

## Un mix casque par musicien

Chaque musicien peut régler ses propres niveaux depuis son téléphone, sans toucher à votre mix.

<img src="images/telephone-casque.png" width="300" alt="Le casque de Marie dans un téléphone : un fader par piste et son volume">

Il faut une carte son avec plus de deux sorties : les enceintes prennent la première paire, et chaque casque en prend une autre.

1. Dans **Casques des musiciens**, tapez un nom, choisissez les sorties et cliquez sur **Ajouter**.
2. La liste **Ce code ouvre** passe sur son casque : le musicien vise le QR code.

- Le casque démarre avec les niveaux de votre mix. Ensuite, vos faders, vos mutes et vos solos ne le changent plus.
- Sur sa page, le musicien a un fader et un muet par piste, le métronome (**Clic**) et son **Volume** général.
- Les pistes que vous créez ensuite arrivent toutes seules dans les casques. Pour en retirer une, enlevez son départ dans la console.
- **Copier le mix principal** remet le casque sur votre mix du moment.
- Dans la console, chaque casque est une piste auxiliaire à son nom : vous pouvez y mettre un limiteur, par exemple.
- `Ctrl+Z` n'annule jamais ce qu'un musicien a réglé.
- Chaque casque occupe un départ par piste, et une piste en a dix.

## Sécurité

- La console est éteinte par défaut, et ne répond qu'aux adresses du réseau local.
- Chaque code jumelle un seul téléphone, et seulement pendant que la fenêtre est ouverte. Il change après cinq erreurs.
- Un téléphone jumelé ne peut que mixer et piloter le transport : il n'a accès ni aux fichiers ni aux autres commandes.
- Le téléphone d'un musicien ne règle que son casque : il ne voit ni la console ni le transport.
- **Retirer** coupe un téléphone aussitôt.
- La liaison n'est pas chiffrée. Utilisez-la sur votre propre Wi-Fi, pas sur un réseau public.

## Si la page ne s'ouvre pas

- Le téléphone doit être sur le même réseau que l'ordinateur, pas en 4G/5G ni sur un Wi-Fi « invité ».
- Le pare-feu de Windows doit autoriser Orion-Studio sur les réseaux privés, et le Wi-Fi doit être déclaré « privé ».
- Si l'ordinateur a plusieurs réseaux, essayez l'autre adresse proposée dans la fenêtre.

`ui.phone_mixer` lit et règle la console par le protocole de contrôle.
