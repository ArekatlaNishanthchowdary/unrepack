//! Checks a finished game folder against the MD5 lists a FitGirl repack puts
//! in it: `_Redist\fitgirl.md5`, and for some games one list per language or
//! component beside it. A line is `<32 hex> *..\path\file`; the path is
//! relative to the list's own folder. It only reads.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use crate::extract::Progress;
use crate::win;

/// Most files named in the result; the rest are counted.
const NAMED: usize = 20;

/// The hash lines of a list: (line number, hash, file as written). Anything
/// else, comments (`;`) included, is skipped.
pub fn lines(text: &str) -> impl Iterator<Item = (usize, &str, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.lines().enumerate().filter_map(|(i, l)| {
        let (h, f) = l.trim().split_once(' ')?;
        (h.len() == 32 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| (i + 1, h, f.trim_start().trim_start_matches('*')))
    })
}

/// A list as text: UTF-8, else one byte per character.
// ponytail: Latin-1 for an ANSI list; another code page's names read as missing.
fn text(b: Vec<u8>) -> String {
    String::from_utf8(b).unwrap_or_else(|e| e.as_bytes().iter().map(|&c| char::from(c)).collect())
}

/// `file` as written in a list in `base` (the list's folder, relative to the
/// game folder), worked out without touching the disk. None if it is
/// absolute, has a drive, or would leave the game folder.
fn resolve(base: &Path, file: &str) -> Option<PathBuf> {
    let mut parts: Vec<String> = base
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if file.starts_with(['\\', '/']) {
        return None;
    }
    for seg in file.split(['\\', '/']) {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s if s.contains(':') => return None,
            s => parts.push(s.to_string()),
        }
    }
    (!parts.is_empty()).then(|| parts.iter().collect())
}

/// (lowercase hash, path from the game folder) of every file a list in
/// `base` names. A path that leaves the game folder is an error.
fn parse(text: &str, base: &Path) -> Result<Vec<(String, PathBuf)>> {
    lines(text)
        .map(|(n, h, f)| {
            let p = resolve(base, f).with_context(|| {
                format!("line {n} names {f}, which is outside the game folder or not relative")
            })?;
            Ok((h.to_lowercase(), p))
        })
        .collect()
}

/// The lists the repack left in `<game>\_Redist`.
pub fn lists(game: &Path) -> Vec<PathBuf> {
    let mut l: Vec<PathBuf> = fs::read_dir(game.join("_Redist"))
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("md5")) && p.is_file())
        .collect();
    l.sort();
    l
}

pub enum Bad {
    Damaged,
    Missing,
    Unreadable(String),
}

pub struct Report {
    pub total: usize,
    pub bad: Vec<(PathBuf, Bad)>,
}

fn hex(h: [u8; 16]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hashes every file the `lists` (paths inside `game`) name. A file that
/// can't be read counts against it; the rest go on.
pub fn run(game: &Path, lists: &[PathBuf]) -> Result<Report> {
    let mut want: Vec<(String, PathBuf)> = Vec::new();
    for l in lists {
        let text = text(fs::read(l).with_context(|| format!("reading {}", l.display()))?);
        let base = l
            .parent()
            .and_then(|d| d.strip_prefix(game).ok())
            .unwrap_or(Path::new(""));
        for e in parse(&text, base).with_context(|| format!("{}", l.display()))? {
            let same = |w: &(String, PathBuf)| {
                w.0 == e.0
                    && w.1.to_string_lossy().to_lowercase() == e.1.to_string_lossy().to_lowercase()
            };
            if !want.iter().any(same) {
                want.push(e);
            }
        }
    }
    let size = |p: &Path| fs::metadata(game.join(p)).map_or(0, |m| m.len());
    let mut progress = Progress::new(want.iter().map(|(_, p)| size(p)).sum());
    let mut bad = Vec::new();
    for (hash, rel) in &want {
        let path = game.join(rel);
        match fs::metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => bad.push((rel.clone(), Bad::Missing)),
            Err(e) => bad.push((rel.clone(), Bad::Unreadable(e.to_string()))),
            Ok(_) => match win::md5_with(&path, &mut |n| progress.add(n, "checking")) {
                Ok(h) if hex(h) == *hash => {}
                Ok(_) => bad.push((rel.clone(), Bad::Damaged)),
                Err(e) => bad.push((rel.clone(), Bad::Unreadable(e.to_string()))),
            },
        }
    }
    Ok(Report {
        total: want.len(),
        bad,
    })
}

/// Says the result on stdout; a mismatch is an error. `unpacked`: the game
/// was just unpacked by this run, so the error says it is there but may not
/// work.
pub fn report(r: &Report, unpacked: bool) -> Result<()> {
    if r.bad.is_empty() {
        say!("all {} files match the repack's MD5 list", r.total);
        return Ok(());
    }
    for (p, b) in r.bad.iter().take(NAMED) {
        match b {
            Bad::Damaged => say!("damaged: {}", p.display()),
            Bad::Missing => say!("missing: {}", p.display()),
            Bad::Unreadable(e) => say!("damaged: {} (can't read it: {e})", p.display()),
        }
    }
    if r.bad.len() > NAMED {
        say!("and {} more", r.bad.len() - NAMED);
    }
    let tail = if unpacked {
        "; the game was unpacked but may not work"
    } else {
        ""
    };
    bail!(
        "{} of {} files don't match the repack's MD5 list{tail}",
        r.bad.len(),
        r.total
    )
}

/// `unrepack check <game folder>`.
pub fn check_cmd(game: &Path) -> Result<()> {
    ensure!(game.is_dir(), "{} isn't a folder", game.display());
    let l = lists(game);
    ensure!(
        !l.is_empty(),
        "no MD5 list in {}: only a FitGirl repack's game folder has one",
        game.join("_Redist").display()
    );
    let r = run(game, &l)?;
    ensure!(r.total > 0, "the MD5 list names no files");
    report(&r, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "900150983cd24fb0d6963f7d28e17f72"; // "abc"

    #[test]
    fn a_utf8_bom_does_not_hide_the_first_file() {
        let text = format!("\u{feff}{H} *..\\fg-01.bin\r\n{H} *..\\fg-02.bin\r\n");
        assert_eq!(
            lines(&text).collect::<Vec<_>>(),
            [(1, H, r"..\fg-01.bin"), (2, H, r"..\fg-02.bin")]
        );
    }

    #[test]
    fn parses_and_resolves() {
        let text = format!(
            "; comment\r\n{H} *..\\steam\\PBZ.exe\r\n{} *..\\platform\\steam\\PBZ.exe\r\n\
             {H} sub/forward.bin\r\nnot a line\r\n",
            H.to_uppercase()
        );
        let l = parse(&text, Path::new("_Redist")).unwrap();
        assert_eq!(l.len(), 3);
        assert_eq!(l[0].1, Path::new("steam").join("PBZ.exe"));
        assert_eq!(
            l[1].1,
            Path::new("platform").join("steam").join("PBZ.exe"),
            "same file name, different folder"
        );
        assert_eq!(l[1].0, H);
        assert_eq!(l[2].1, Path::new("_Redist").join("sub").join("forward.bin"));
        for bad in [
            "..\\..\\x",
            "\\x",
            "/x",
            "C:\\x",
            "c:x",
            "..\\_Redist\\..\\..\\x",
            "a:b",
            "..",
        ] {
            let e = parse(&format!("{H} *{bad}\n"), Path::new("_Redist"));
            assert!(e.is_err(), "{bad:?}");
        }
        let e = parse(&format!("\n{H} *..\\..\\x\n"), Path::new("_Redist")).unwrap_err();
        assert!(format!("{e:#}").contains("line 2"), "{e:#}");
        // A list in the game folder itself can't go up either.
        assert!(parse(&format!("{H} *..\\x\n"), Path::new("")).is_err());
    }

    #[test]
    fn lists_with_accented_names_read() {
        assert_eq!(text(b"caf\xe9".to_vec()), "caf\u{e9}");
        assert_eq!(text("caf\u{e9}".into()), "caf\u{e9}");
    }

    #[test]
    fn matches_damaged_and_missing() {
        let d = tempfile::tempdir().unwrap();
        let g = d.path();
        fs::create_dir_all(g.join("_Redist")).unwrap();
        fs::create_dir_all(g.join("a").join("b")).unwrap();
        fs::write(g.join("ok.txt"), b"abc").unwrap();
        fs::write(g.join("a").join("b").join("ok.txt"), b"abc").unwrap();
        fs::write(g.join("a").join("bad.txt"), b"abd").unwrap();
        fs::write(
            g.join("_Redist").join("fitgirl.md5"),
            format!(
                "{H} *..\\ok.txt\n{H} *..\\a\\b\\ok.txt\n{H} *..\\a\\bad.txt\n{H} *..\\gone.txt\n"
            ),
        )
        .unwrap();
        fs::write(
            g.join("_Redist").join("other.MD5"),
            format!("{H} *..\\ok.txt\n"),
        )
        .unwrap();
        fs::write(g.join("_Redist").join("notes.txt"), "x").unwrap();
        let l = lists(g);
        assert_eq!(l.len(), 2);
        let r = run(g, &l).unwrap();
        assert_eq!(r.total, 4, "the repeated line is counted once");
        assert_eq!(r.bad.len(), 2);
        assert!(matches!(r.bad[0], (_, Bad::Damaged)));
        assert!(matches!(r.bad[1], (_, Bad::Missing)));
        let e = report(&r, true).unwrap_err().to_string();
        assert_eq!(
            e,
            "2 of 4 files don't match the repack's MD5 list; the game was unpacked but may not work"
        );
        fs::remove_file(g.join("a").join("bad.txt")).unwrap();
        fs::write(g.join("a").join("bad.txt"), b"abc").unwrap();
        fs::write(g.join("gone.txt"), b"abc").unwrap();
        let r = run(g, &l).unwrap();
        assert!(r.bad.is_empty());
        report(&r, false).unwrap();
        check_cmd(g).unwrap();
        assert!(check_cmd(&g.join("a")).is_err(), "no list there");
    }

    /// Needs a real fitgirl.md5 (the one in `_Redist`): UNREPACK_TEST_LIST=<path>.
    #[test]
    #[ignore]
    fn real_list() {
        let text = fs::read_to_string(std::env::var("UNREPACK_TEST_LIST").unwrap()).unwrap();
        let l = parse(&text, Path::new("_Redist")).unwrap();
        println!("{} entries", l.len());
        for (_, p) in l.iter().filter(|(_, p)| p.ends_with("PBZ.exe")) {
            println!("{}", p.display());
        }
        assert_eq!(l.len(), lines(&text).count());
    }
}
