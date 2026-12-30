use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const ID: &[u8] = b"Inno Setup Setup Data (5.5.0) (u)";

// Keep the overlap so a header split across reads still matches.
fn has_header(path: &Path) -> std::io::Result<bool> {
    let mut file = fs::File::open(path)?;
    let mut buf = [0; 65536];
    let mut kept = 0;
    loop {
        let n = file.read(&mut buf[kept..])?;
        if n == 0 {
            return Ok(false);
        }
        let end = kept + n;
        if buf[..end].windows(ID.len()).any(|w| w == ID) {
            return Ok(true);
        }
        kept = end.min(ID.len() - 1);
        buf.copy_within(end - kept..end, 0);
    }
}

pub fn candidates(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        if name == "setup.exe" {
            return vec![e.path()];
        }
        if name.starts_with("setup")
            && name.ends_with(".exe")
            && e.file_type().is_ok_and(|t| t.is_file())
        {
            files.push(e.path());
        }
    }
    files.retain(|p| has_header(p).unwrap_or(false));
    files.sort();
    files
}
