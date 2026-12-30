# RELAY : les effets externes en insert

RELAY est un insert intégré à Orion-Studio. Il envoie la piste vers un appareil externe (compresseur, égaliseur, réverbe…) par
les sorties de la carte son, et la ramène par ses entrées, comme un plug-in.

## S'en servir

1. Branchez l'appareil sur des sorties et des entrées libres, par exemple sorties 3-4 et entrées 3-4. Pas celles des écoutes :
   l'appareil recevrait tout le mix.
2. Sur la piste, insérez **RELAY** (catégorie Autres), puis choisissez l'envoi et le retour. Le câblage peut suivre le format de
   la piste, être mono, ou partir en mono et revenir en stéréo.
3. Baissez les écoutes et cliquez sur **Mesurer l'aller-retour**. RELAY envoie une rafale de bruit de 40 ms, la retrouve dans le
   retour et en déduit le retard à l'échantillon près, la phase et le niveau. La compensation de délai cale alors le retour avec les
   autres pistes.
4. Réglez les niveaux d'envoi et de retour, et le mixage (compression parallèle : le son direct attend le retour).
5. Notez les réglages de l'appareil, ou joignez-en une photo (JPEG ou PNG). La photo reste à sa place : la session garde son chemin.

La mesure est à refaire quand la carte son, sa fréquence ou son buffer changent : la fenêtre le dit. Avec ASIO, l'entrée et la sortie
avancent ensemble, donc la mesure reste valable d'une ouverture à l'autre. Avec les autres pilotes, elle vaut jusqu'à la fermeture
ou au prochain décrochage. Sous Linux, un serveur de son comme PulseAudio peut décaler le retour sans le signaler : préférez-y
l'accès direct à la carte.

## Réduire le retard

RELAY n'ajoute aucun retard en ASIO : il ne reste que les convertisseurs, l'appareil et le buffer de la carte, compté une fois à
l'aller et une fois au retour. Choisissez donc le plus petit buffer qui passe sans craquement (64 ou 128 pour enregistrer, plus grand
pour mixer). Avec les autres pilotes, RELAY observe la carte une demi-seconde, puis garde un demi-buffer de marge.
Refaites la mesure après un changement de buffer.

Configuration › Moteur de lecture › **Trouver la meilleure taille de tampon** le cherche pour vous : la session est lue sans son avec
64, 128, 256 échantillons, etc., pendant que l'ordinateur est occupé 40 % du temps en plus, et la plus petite taille qui tient huit
secondes sans décrochage est gardée. Si le pilote n'accepte qu'une taille, elle se règle dans son propre panneau de configuration.
Sous Windows, la même fenêtre prévient quand un pilote ASIO est installé mais pas utilisé, et permet d'y passer.

## Bounce

Un appareil externe joue en temps réel. Le bounce du mix se fait donc en temps réel dès qu'un RELAY est actif. L'export des stems,
la fonction Commit et le bounce en ligne de commande sont refusés tant que RELAY n'est pas en bypass : ils rendraient la piste sans
l'appareil. Pour figer une piste, enregistrez sa sortie sur une autre.

## Cartes son

Toute carte convient si elle a assez d'entrées et de sorties sur **un même périphérique** :

| Système | Ce qui s'ouvre |
|---|---|
| Windows, ASIO | toutes les entrées et sorties de la carte (recommandé) |
| Windows, WASAPI | les canaux du périphérique choisi ; beaucoup de cartes y sont découpées en paires |
| macOS, Core Audio | toutes les sorties |
| Linux, ALSA | autant de canaux que la session en demande |

ASIO n'est pas compilé par défaut : il faut LLVM, puis `cargo run --release -p orion-studio --features asio`. Le pilote ASIO se
choisit ensuite dans Configuration › Moteur de lecture.

## Dans le code

`crates/dsp/src/plugins/relay.rs` (le traitement et la mesure), `crates/mix/src/routing.rs` (`hardware_inserts`),
`crates/playback/src/record.rs` (`HardwareReader`, qui garde l'entrée en pas avec la sortie), `crates/engine/src/cmd/relay.rs`,
`crates/ui-egui/src/relay.rs` et `panels/relay_window.rs`.
