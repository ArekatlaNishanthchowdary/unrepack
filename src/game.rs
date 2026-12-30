//! Finds the game's .exe in a finished game folder: the shortcut Setup's
//! [Icons] make, else a guess. Says it as a stable line on stdout:
//!
//!   game: <full path>[TAB<parameters>TAB<working folder>TAB<icon name>]
//!   game (a guess): <full path>
//!
//! The tail is there whenever Setup gives any of the three; an empty field
//! is empty. Parameters and the folder have `{app}` filled in.

use std::fs;
use std::path::{Path, PathBuf};

use crate::inno::{self, Icon};

pub struct Game {
    pub path: PathBuf,
    pub params: String,
    pub dir: String,
    pub name: String,
}

/// Programs that are never the game: uninstallers, installers, redistributables,
/// crash reporters and unpackers.
const HELPERS: &[&str] = &[
    "unins",
    "setup",
    "redist",
    "dxwebsetup",
    "dxsetup",
    "crash",
    "helper",
    "7z",
    "8za",
    "checkenv",
    "dotnet",
    "oalinst",
    "physx",
    "vc_",
    "easyanticheat",
    "prereq",
    "unarc",
    "quicksfv",
    "cls-",
];
const MAX_GUESSES: usize = 3;
const MAX_DEPTH: usize = 6;

/// Inside `out`, a file that is there (no `..`, no link out).
fn inside(out: &Path, rel: &str) -> Option<PathBuf> {
    let path = out.join(rel);
    let (p, o) = (fs::canonicalize(&path).ok()?, fs::canonicalize(out).ok()?);
    (inno::safe_name(rel) && p.starts_with(o) && p.is_file()).then_some(path)
}

fn helper(name: &str) -> bool {
    let n = name.to_lowercase();
    HELPERS.iter().any(|h| n.contains(h))
}

/// `{app}` filled in, or None if another constant is left.
fn expand(s: &str, out: &Path) -> Option<String> {
    // Only Setup's text contains constants. The install path may have literal braces.
    if s.split("{app}").any(|part| part.contains('{')) {
        return None;
    }
    Some(
        s.replace("{app}", &out.display().to_string())
            .replace(|c: char| c.is_control(), " "),
    )
}

/// The first usable icon: desktop ones first, then the others in Setup's
/// order. Usable: an .exe under `{app}` that exists, not an uninstaller or
/// redistributable. Tasks and Check are ignored; the shortcut is only offered.
pub fn from_icons(out: &Path, icons: &[Icon]) -> Option<Game> {
    let desktop = |i: &Icon| {
        ["{commondesktop}", "{userdesktop}", "{autodesktop}"]
            .iter()
            .any(|d| i.name.starts_with(&format!("{d}\\")))
    };
    let mut order: Vec<&Icon> = icons.iter().collect();
    order.sort_by_key(|i| !desktop(i));
    order.into_iter().find_map(|i| {
        let rel = i.target.strip_prefix("{app}\\")?;
        let skip = rel
            .split('\\')
            .any(|p| p.to_lowercase().contains("redist") || p.to_lowercase().starts_with("unins"));
        if skip || !rel.to_lowercase().ends_with(".exe") {
            return None;
        }
        let path = inside(out, rel)?;
        let params = expand(&i.params, out)?;
        // A working folder that isn't a folder of the game is left to the exe's own.
        let dir = expand(i.dir.trim_end_matches('\\'), out)?;
        let root = out.display().to_string();
        let dir = match dir.strip_prefix(&root) {
            Some("") => dir,
            Some(sub) if sub.starts_with('\\') && inno::safe_name(&sub[1..]) => dir,
            _ => String::new(),
        };
        let dir = if Path::new(&dir).is_dir() {
            dir
        } else {
            String::new()
        };
        let name = i.name.rsplit('\\').next().unwrap_or("").to_string();
        Some(Game {
            path,
            params,
            dir,
            name,
        })
    })
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<(u64, PathBuf)>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            let skip =
                name.contains("redist") || name == "directx" || name.starts_with(".unrepack");
            if !skip && depth < MAX_DEPTH {
                walk(&e.path(), depth + 1, out);
            }
        } else if t.is_file() && name.ends_with(".exe") && !helper(&name) {
            out.push((e.metadata().map_or(0, |m| m.len()), e.path()));
        }
    }
}

/// Up to three .exe files that may be the game, largest first.
/// ponytail: the size is the only clue, so a big tool beats a small launcher;
/// the caller says it is a guess.
pub fn guess(out: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    walk(out, 0, &mut found);
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.into_iter().take(MAX_GUESSES).map(|f| f.1).collect()
}

pub fn line(g: &Game) -> String {
    if g.params.is_empty() && g.dir.is_empty() && g.name.is_empty() {
        format!("game: {}", g.path.display())
    } else {
        format!(
            "game: {}\t{}\t{}\t{}",
            g.path.display(),
            g.params,
            g.dir,
            g.name
        )
    }
}

/// Says where the game's .exe is, from `setup` (the repack's Setup.exe) if
/// it declares one. Nothing here can fail an extraction.
pub fn announce(out: &Path, setup: Option<&Path>) {
    let icons = setup.and_then(|s| inno::icons(s).ok()).unwrap_or_default();
    if let Some(g) = from_icons(out, &icons) {
        say!("{}", line(&g));
    } else {
        for p in guess(out) {
            say!("game (a guess): {}", p.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon(name: &str, target: &str) -> Icon {
        Icon {
            name: name.into(),
            target: target.into(),
            params: String::new(),
            dir: String::new(),
        }
    }

    fn put(root: &Path, rel: &str, size: usize) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, vec![0u8; size]).unwrap();
    }

    #[test]
    fn icons_are_filtered_and_preferred() {
        let d = tempfile::tempdir().unwrap();
        let o = &d.path().join("Game {2026}");
        put(o, "steam/PBZ.exe", 1);
        put(o, "platform/steam/PBZ.exe", 2);
        put(o, "unins000.exe", 1);
        put(o, "_Redist/vc.exe", 1);
        let icons = [
            icon("{group}\\Uninstall X", "{app}\\unins000.exe"),
            icon("{group}\\Redist", "{app}\\_Redist\\vc.exe"),
            icon("{group}\\Site", "{app}\\site.url"),
            icon("{group}\\Gone", "{app}\\gone.exe"),
            icon("{group}\\Out", "{app}\\..\\x.exe"),
            icon("{group}\\Game", "{app}\\steam\\PBZ.exe"),
            icon("{commondesktop}\\Game", "{app}\\platform\\steam\\PBZ.exe"),
        ];
        let g = from_icons(o, &icons).unwrap();
        assert_eq!(g.path, o.join("platform/steam/PBZ.exe"), "desktop first");
        assert_eq!(g.name, "Game");
        let g = from_icons(o, &icons[..6]).unwrap();
        assert_eq!(g.path, o.join("steam/PBZ.exe"));
        assert!(from_icons(o, &icons[..5]).is_none());
        let mut i = icon("{group}\\G", "{app}\\steam\\PBZ.exe");
        i.params = "-a\t{app}\\x".into();
        i.dir = "{app}\\steam\\".into();
        let g = from_icons(o, &[i]).unwrap();
        assert_eq!(g.params, format!("-a {}\\x", o.display()));
        assert_eq!(g.dir, format!("{}\\steam", o.display()));
        assert_eq!(
            line(&g),
            format!("game: {}\t{}\t{}\tG", g.path.display(), g.params, g.dir)
        );
        let mut i = icon("{group}\\G", "{app}\\steam\\PBZ.exe");
        i.params = "{userdocs}".into();
        assert!(from_icons(o, &[i]).is_none(), "can't fill in the constant");
        let mut i = icon("{group}\\G", "{app}\\steam\\PBZ.exe");
        i.dir = "{app}\\..".into();
        assert_eq!(
            from_icons(o, &[i]).unwrap().dir,
            "",
            "outside the game folder"
        );
    }

    #[test]
    fn guesses_skip_helpers_largest_first() {
        let d = tempfile::tempdir().unwrap();
        let o = d.path();
        put(o, "Game.exe", 50);
        put(o, "bin/Big.exe", 90);
        put(o, "bin/Small.exe", 10);
        put(o, "bin/Tiny.exe", 5);
        put(o, "unins000.exe", 999);
        put(o, "_Redist/dxwebsetup.exe", 999);
        put(o, "UnityCrashHandler64.exe", 999);
        put(o, "readme.txt", 999);
        let g = guess(o);
        assert_eq!(
            g,
            [
                o.join("bin/Big.exe"),
                o.join("Game.exe"),
                o.join("bin/Small.exe")
            ]
        );
        assert!(guess(&o.join("none")).is_empty());
    }

    /// Needs a real Setup.exe: UNREPACK_TEST_SETUP=<path>. Small files stand
    /// in for the game's two PBZ.exe.
    #[test]
    #[ignore]
    fn real_setup_finds_the_game() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "steam/PBZ.exe", 1);
        put(d.path(), "platform/steam/PBZ.exe", 2);
        let setup = std::env::var("UNREPACK_TEST_SETUP").unwrap();
        let g = from_icons(d.path(), &inno::icons(Path::new(&setup)).unwrap()).unwrap();
        println!("{}", line(&g));
        assert_eq!(g.path, d.path().join("platform/steam/PBZ.exe"));
    }
}
