//! Embeds the skills under `skills/`, which the server serves at `skill://earth/…`.
fn main() {
    veoveo_skills::build::embed_skills("skills").expect("Earth's skills");
}
