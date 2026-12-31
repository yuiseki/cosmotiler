//! Writes the sound files that fuzzing starts from into `corpus/`.

#[path = "../../tests/feed/mod.rs"]
mod feed;

fn main() {
    for (name, _) in feed::READERS {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, bytes) in feed::sound(name).iter().enumerate() {
            std::fs::write(dir.join(format!("sound-{i}")), bytes).unwrap();
        }
    }
}
