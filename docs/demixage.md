# Démixer en pistes

Clic droit sur un clip audio › **Démixer en pistes...** (ou menu Clip). Le clip est séparé en 4 pistes (voix, batterie, basse,
autres instruments) ou en 6 (guitare et piano en plus), placées sous la sienne et calées avec elle.

- Tout se passe sur l'ordinateur. Le modèle (166 Mo pour 4 pistes, 136 Mo pour 6) est téléchargé la première fois depuis
  Hugging Face, vérifié par son empreinte SHA-256, puis gardé dans le dossier `Models` des réglages.
- La somme des pistes redonne exactement le clip : ce qu'aucune autre piste n'a pris va dans « Autres instruments ».
- Un instrument absent du son n'a pas de piste. Une seule annulation défait tout. Clips mono ou stéréo de 15 minutes au plus.

Le modèle est HT-Demucs (Meta, code sous licence MIT), exporté en ONNX par StemSplit et exécuté par `rten`
(`crates/unmix`). La licence du modèle entraîné n'est pas claire : à vérifier avant de distribuer Orion-Studio avec.
