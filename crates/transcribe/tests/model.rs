//! With the real networks, in the folder `SOUNDCRAFT_TRANSCRIBE_MODELS` names; without it there is nothing to test. Every
//! `<name>.f32` there (mono, 16 kHz) is transcribed and its text must be close to `<name>.txt`.
use soundcraft_transcribe::{Model, Progress, transcribe};

fn plain(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// The share of words that differ.
fn wrong(a: &[String], b: &[String]) -> f64 {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (corner + usize::from(x != y)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()] as f64 / a.len().max(1) as f64
}

#[test]
fn the_words_are_those_that_are_said() {
    let Some(dir) = std::env::var_os("SOUNDCRAFT_TRANSCRIBE_MODELS").map(std::path::PathBuf::from) else { return };
    for file in std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "f32")) {
        let sound: Vec<f32> = std::fs::read(&file).unwrap().as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        let expected = plain(&std::fs::read_to_string(file.with_extension("txt")).unwrap());
        for model in Model::ALL {
            let began = std::time::Instant::now();
            let seconds = sound.len() as f64 / 16_000.0;
            let t = transcribe(&dir, model, std::slice::from_ref(&sound), 16_000, None, &Progress::default()).expect("it runs");
            let text: Vec<&str> = t.phrases.iter().map(|p| p.text.as_str()).collect();
            let wrong = wrong(&expected, &plain(&text.join(" ")));
            println!(
                "{} {model:?} {} {seconds:.0} s in {:.1} s, {:.0} % wrong",
                file.display(),
                t.language,
                began.elapsed().as_secs_f32(),
                wrong * 100.0
            );
            t.phrases.iter().for_each(|p| println!("  {:.2} {:.2} {}", p.start, p.end, p.text));
            assert!(wrong < 0.25);
            assert!(t.phrases.windows(2).all(|w| w[0].end <= w[1].start + 0.01) && t.phrases.iter().all(|p| p.end <= seconds + 0.01));
        }
    }
}
