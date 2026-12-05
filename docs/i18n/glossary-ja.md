# Japanese glossary

The decisions behind SoundCraft's Japanese wording. The strings live in
`crates/ui-egui/src/i18n/ja.tsv`; the mechanism is in [`../localization.md`](../localization.md).
For the general rules see [`glossary.md`](glossary.md).

**Clean room.** Every entry is written from the plain meaning of the English source text. Do not
consult another product's translation files, string tables or localized interface. Where a term is
hard, argue it here, not with a source we are not allowed to read.

**Review status.** AI-assisted wording; no native-speaking audio engineer has read it yet. Terms
marked *open* are the first questions for that review.

## Terms

| English | Ours | Why |
|---|---|---|
| Session | セッション | the project document |
| Track | トラック | audio, MIDI and instrument tracks alike |
| Clip / Region | クリップ | the catalog has one word for both; a piece of audio or MIDI on the timeline |
| Bus | バス | signal-routing bus |
| Insert / Send | インサート / センド | katakana, as in everyday use |
| Plugin | プラグイン | without a hyphen, one word |
| Automation | オートメーション | |
| Grid / Snap to Grid | 区切り / 区切りに吸着 | what the grid does: it divides time; *open* (グリッド is the common loanword) |
| Quantize | クオンタイズ | |
| Nudge | 微調整 | a small move; `Fine` of a pitch control stays ファイン so the two differ |
| Undo / Redo | 取り消す / やり直す | |
| Preferences | 環境設定 | |
| Bounce | バウンス | |
| Commit (rendering) | 確定 | commits an effect into audio; `Commits` of the credits table is コミット (version control) |
| Latch / Touch / Read / Write | ラッチ / タッチ / 読み取り / 書き込み | automation modes |
| Pre-roll / Post-roll | プリロール / ポストロール | |
| Meter | 拍子 (music) / メーター (level) | by context: `Meter denominator` is the time signature, `Meter Type` the level meter |
| Show / Hide... | 表示 / 隠す... | *open*: 表示 / 非表示 reads more like a toggle pair |
| Playlist | プレイリスト | |
| Marker / Memory Location | マーカー / メモリーロケーション | |

## Style

- A half-width space separates Latin text and numbers from Japanese (`MIDI ノート`, `{n} フレーム`);
  an exception is a number directly followed by a counter in a sentence (`1つ以上`).
- Sentence-ending punctuation is `。`; labels have none. Keep a trailing `…`/`...` exactly as in the
  English, and every `{name}` / `{}` placeholder. Positional `{}` cannot be reordered, so a
  translation keeps the English order of its values.
- Quotation marks are 「」.
- Product, standard and format names stay as they are (Elastic Audio, Dyn3 Compressor/Limiter,
  MusicXML, Broadcast Wave, VST3, CLAP).
- Keyboard names stay English (Cmd, Ctrl, Alt, Shift); arrow keys are drawn as ↑ ↓ ← →.
- Short knob labels may be abbreviated (`コンプ`, `サチュ`) where the English is.
