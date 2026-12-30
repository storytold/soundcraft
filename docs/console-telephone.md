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

## Sécurité

- La console est éteinte par défaut, et ne répond qu'aux adresses du réseau local.
- Chaque code jumelle un seul téléphone, et seulement pendant que la fenêtre est ouverte. Il change après cinq erreurs.
- Un téléphone jumelé ne peut que mixer et piloter le transport : il n'a accès ni aux fichiers ni aux autres commandes.
- **Retirer** coupe un téléphone aussitôt.
- La liaison n'est pas chiffrée. Utilisez-la sur votre propre Wi-Fi, pas sur un réseau public.

## Si la page ne s'ouvre pas

- Le téléphone doit être sur le même réseau que l'ordinateur, pas en 4G/5G ni sur un Wi-Fi « invité ».
- Le pare-feu de Windows doit autoriser Orion-Studio sur les réseaux privés, et le Wi-Fi doit être déclaré « privé ».
- Si l'ordinateur a plusieurs réseaux, essayez l'autre adresse proposée dans la fenêtre.

`ui.phone_mixer` lit et règle la console par le protocole de contrôle.
