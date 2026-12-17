use serde_json::{Value, json};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(out) = args.first() else {
        eprintln!("usage: bounce_bench OUT.wav [reps] [JSON params]");
        std::process::exit(2);
    };
    let reps = args.get(1).and_then(|r| r.parse().ok()).unwrap_or(5usize);
    let mut params = args.get(2).and_then(|p| serde_json::from_str::<Value>(p).ok()).unwrap_or_else(|| json!({}));
    let path = std::path::Path::new(out);
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let stage = tempfile::tempdir_in(parent).unwrap_or_else(|err| {
        eprintln!("cannot prepare benchmark outputs: {err}");
        std::process::exit(1);
    });
    let extension = path.extension().unwrap_or_default();
    let mut e = soundcraft_engine::demo::demo_engine();
    let mut times = Vec::new();
    let mut last = Value::Null;
    for n in 0..reps {
        let destination = if n + 1 == reps { path.to_path_buf() } else { stage.path().join(format!("Mix-{n}")).with_extension(extension) };
        if let Some(m) = params.as_object_mut() {
            m.insert("path".into(), json!(destination));
        }
        let t0 = Instant::now();
        match e.execute("file.bounce_mix", &params) {
            Ok(v) => last = v,
            Err(err) => {
                eprintln!("bounce failed: {err}");
                drop(stage);
                std::process::exit(1);
            }
        }
        times.push(t0.elapsed().as_secs_f64());
    }
    let total: f64 = times.iter().sum();
    let min = times.iter().copied().fold(f64::INFINITY, f64::min);
    println!("{last}");
    println!("total {total:.4} s, min {min:.4} s over {reps} bounces");
}
