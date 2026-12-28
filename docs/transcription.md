# Transcrire les paroles

Clic droit sur un clip audio › **Transcrire les paroles...** (ou menu Clip). Le texte apparaît sous la piste, phrase par phrase, dans
la voie de transcription (menu Affichage pour la montrer ou la cacher).

- Un clic sur une phrase sélectionne son passage ; un double-clic corrige les mots ; un texte vidé la supprime. Tout s'annule.
- Le texte appartient au son : il suit le clip quand on le déplace, le coupe, le copie ou l'étire.
- **Exporter...** écrit des sous-titres (.srt), des paroles minutées (.lrc) ou du texte (.txt).
- Tout se passe sur l'ordinateur. Le modèle (375 Mo « Précis », 160 Mo « Rapide ») est téléchargé une seule fois depuis Hugging Face,
  vérifié par son empreinte SHA-256, puis gardé dans le dossier `Models` des réglages. Le son n'est jamais envoyé.
- 99 langues, trouvées automatiquement ou choisies. Pour une chanson, démixer d'abord et transcrire la voix.

Le modèle est Whisper (OpenAI, licence MIT), « base » ou « small », exporté en ONNX par le projet sherpa-onnx (Apache-2.0) et exécuté
par `rten` (`crates/transcribe`). Test avec les vrais modèles : `SOUNDCRAFT_TRANSCRIBE_MODELS=<dossier> cargo test -p
soundcraft-transcribe`. Mesuré sur 49 s de voix de synthèse française : 1 % de mots faux en « Précis », 6 % en « Rapide ».
