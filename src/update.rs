//! `unrepack update`: the only command that touches the network. It asks
//! GitHub which release is newest, downloads its zip with the curl that comes
//! with Windows, checks the zip against the release's SHA-256 file, and
//! swaps the programs next to this one for the new ones.
//! ponytail: the checksum comes from the same release as the zip, so it
//! catches damage, not a hijacked GitHub account; signing the zip would.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

use crate::extract::{self, Decoders, Job, Progress};
use crate::resume::Mode;
use crate::{win, zip};

const REPO: &str = "https://github.com/ArekatlaNishanthchowdary/unrepack";
const HOST: &str = "unrepack-clshost.exe";
/// What a release's zip must hold, next to each other.
const EXES: [&str; 3] = ["unrepack.exe", "unrepack-gui.exe", HOST];
/// Beside the programs: the download, the unpacked release, and the files
/// it replaced. The old programs may still be running, so it is removed
/// at the next update, not at the end of this one.
const STAGE: &str = ".unrepack-update";

type Version = [u64; 3];

/// `X.Y.Z`: exactly three numbers, nothing else.
fn parse_version(s: &str) -> Option<Version> {
    let mut parts = s.split('.');
    let mut v = [0; 3];
    for n in &mut v {
        let p = parts.next()?;
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *n = p.parse().ok()?;
    }
    parts.next().is_none().then_some(v)
}

/// The version in the address GitHub sends `releases/latest` to, as text and
/// as numbers. Anything but `<repo>/releases/tag/vX.Y.Z` is refused.
fn tag_version(url: &str) -> Result<(String, Version)> {
    url.trim()
        .strip_prefix(&format!("{REPO}/releases/tag/v"))
        .and_then(|t| Some((t.to_string(), parse_version(t)?)))
        .with_context(|| format!("GitHub sent the unexpected address '{}'", url.trim()))
}

/// Runs the system's own curl, never one found through PATH, and returns what
/// it printed. `-q` first: no .curlrc may change what it does.
fn curl(args: &[&str], max_secs: u32) -> Result<String> {
    use std::os::windows::process::CommandExt;
    let root = std::env::var_os("SystemRoot").context("SystemRoot isn't set")?;
    let exe = Path::new(&root).join("System32").join("curl.exe");
    let o = Command::new(&exe)
        .args(["-q", "--proto", "=https", "--proto-redir", "=https"])
        .args([
            "--connect-timeout",
            "20",
            "--max-time",
            &max_secs.to_string(),
        ])
        .args(args)
        .stdin(std::process::Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .with_context(|| format!("starting {}", exe.display()))?;
    ensure!(
        o.status.success(),
        "can't reach github.com ({})",
        String::from_utf8_lossy(&o.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// The newest published release. The address skips drafts.
fn latest() -> Result<(String, Version)> {
    let url = format!("{REPO}/releases/latest");
    tag_version(&curl(
        &["-fsS", "-o", "NUL", "-w", "%{redirect_url}", &url],
        30,
    )?)
}

/// The hash in a release's `.sha256` file: `<64 hex digits> *<zip name>`.
fn parse_sha(text: &str, zip_name: &str) -> Result<String> {
    let line = text.trim_end();
    match line.split_once(" *") {
        Some((h, n))
            if h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) && n == zip_name =>
        {
            Ok(h.to_ascii_lowercase())
        }
        _ => bail!("the .sha256 file isn't `<hash> *{zip_name}`"),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn cant_create(p: &Path, e: &io::Error) -> anyhow::Error {
    anyhow::anyhow!(
        "can't create {} ({e}). If the folder isn't writable, run as administrator, or \
         download the newest release by hand from {REPO}/releases/latest",
        p.display()
    )
}

fn mkdir(p: &Path) -> Result<()> {
    fs::create_dir_all(p).map_err(|e| cant_create(p, &e))
}

/// One update at a time in `dir`: two windows opened together would clear
/// each other's staging folder, backups included. Nobody else can open the
/// file while it is held, and Windows deletes it when it is let go, even by
/// a crash.
fn lock(dir: &Path) -> Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
    let p = dir.join(".unrepack-update.lock");
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(&p)
        .map_err(|e| match e.raw_os_error() {
            Some(32) => anyhow::anyhow!("another update is running in this folder"),
            _ => cant_create(&p, &e),
        })
}

/// Held open for the whole of an extraction: `update` can't rename the host
/// while it is (nobody else may delete it), so the host an extraction keeps
/// starting is never swapped under it. Starting it is still allowed.
/// ponytail: an extraction that starts between the update's check and its
/// first rename isn't seen; the window is a few milliseconds.
pub fn hold_host() -> Option<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let host = std::env::current_exe().ok()?.with_file_name(HOST);
    fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(host)
        .ok()
}

/// Moves each new file in, the current one of the same name going to `old`
/// first; on any failure puts everything back.
fn swap(top: &Path, dir: &Path, old: &Path, names: &[OsString]) -> Result<()> {
    // Files whose new copy is in place, and whether an old one was moved out.
    let mut done: Vec<(&OsString, bool)> = Vec::new();
    for n in names {
        let (src, dst, bak) = (top.join(n), dir.join(n), old.join(n));
        let had = dst.exists();
        let r = (|| {
            if had {
                fs::rename(&dst, &bak)?;
            }
            fs::rename(&src, &dst).inspect_err(|_| {
                if had {
                    let _ = fs::rename(&bak, &dst);
                }
            })
        })();
        let Err(e) = r else {
            done.push((n, had));
            continue;
        };
        let mut stuck = Vec::new();
        for (n, had) in done.into_iter().rev() {
            let (src, dst) = (top.join(n), dir.join(n));
            if fs::rename(&dst, &src).is_err() || (had && fs::rename(old.join(n), &dst).is_err()) {
                stuck.push(n.to_string_lossy().into_owned());
            }
        }
        let n = n.to_string_lossy();
        let undone = if stuck.is_empty() {
            "nothing was changed".to_string()
        } else {
            format!(
                "these could not be put back, copy them from {}: {}",
                old.display(),
                stuck.join(", ")
            )
        };
        if n == HOST && e.raw_os_error() == Some(32) {
            bail!("an unpacking is running from this folder; try again when it is done ({undone})");
        }
        bail!("can't replace {n} ({e}); {undone}");
    }
    Ok(())
}

/// Checks `zip_file` against the release's `.sha256` text, unpacks it and
/// swaps its programs and files into `dir`, all or nothing. Files in `dir`
/// the release doesn't hold stay.
pub fn install(zip_file: &Path, sha_text: &str, version: &str, dir: &Path) -> Result<()> {
    let zip_name = zip_file
        .file_name()
        .and_then(|n| n.to_str())
        .context("the zip has no name")?;
    let want = parse_sha(sha_text, zip_name)?;
    let got =
        hex(&win::sha256(zip_file).with_context(|| format!("reading {}", zip_file.display()))?);
    ensure!(
        got == want,
        "{zip_name} doesn't match its SHA-256, so the download is damaged. Nothing was changed"
    );
    let stage = dir.join(STAGE);
    let (new, old) = (stage.join("new"), stage.join("old"));
    let _ = fs::remove_dir_all(&new);
    mkdir(&new)?;
    mkdir(&old)?;
    let arc = zip::open(zip_file).context("reading the update")?;
    let dec = Decoders {
        dir: Err("ZIPs need no decoders".into()),
        host: PathBuf::new(),
        work: stage.join("work"),
        pending: Vec::new(),
    };
    let job = Job {
        data: zip_file,
        archive: &arc,
    };
    extract::run(
        &job,
        &dec,
        &new,
        Mode::Keep,
        None,
        &mut Progress::new(arc.unpacked()),
    )
    .context("unpacking the update")?;
    // One folder, named for the version, holding the programs.
    let top_name = format!("unrepack-{version}-windows-x64");
    let tops: Vec<_> = fs::read_dir(&new)?.collect::<io::Result<_>>()?;
    ensure!(
        tops.len() == 1 && tops[0].file_name() == top_name.as_str(),
        "the update isn't one folder named {top_name}"
    );
    let top = new.join(&top_name);
    let mut names = Vec::new();
    for e in fs::read_dir(&top)? {
        let e = e?;
        ensure!(
            e.file_type()?.is_file(),
            "the update holds a folder, {}",
            e.file_name().to_string_lossy()
        );
        names.push(e.file_name());
    }
    for exe in EXES {
        ensure!(names.iter().any(|n| n == exe), "the update has no {exe}");
    }
    // The host first: if an unpacking holds it, nothing has changed yet.
    names.sort_by_key(|n| n != HOST);
    swap(&top, dir, &old, &names)
}

/// `unrepack update`, or `--check` to only look.
pub fn run(check: bool) -> Result<()> {
    let dir = std::env::current_exe()?
        .parent()
        .context("this program has no folder")?
        .to_path_buf();
    let stage = dir.join(STAGE);
    // Only whoever holds the lock may clear the staging folder. A check lets
    // go of it at once, an update keeps it to the end.
    let mut lock = Some(lock(&dir));
    let cleared = match &lock {
        Some(Ok(_)) => fs::remove_dir_all(&stage),
        _ => Ok(()),
    };
    if check {
        lock = None;
    }
    let (tag, latest) = latest()?;
    let mine = env!("CARGO_PKG_VERSION");
    if latest <= parse_version(mine).context("this program's version isn't X.Y.Z")? {
        say!("up to date: {mine}");
        return Ok(());
    }
    if check {
        say!("update available: {tag}");
        return Ok(());
    }
    let _lock = lock.transpose()?;
    if let Err(e) = cleared
        && e.kind() != io::ErrorKind::NotFound
    {
        bail!(
            "can't remove the last update's leftovers in {} ({e}); close unrepack and try again",
            stage.display()
        );
    }
    mkdir(&stage)?;
    let name = format!("unrepack-{tag}-windows-x64.zip");
    let url = format!("{REPO}/releases/download/v{tag}/{name}");
    let (zip_file, sha_file) = (stage.join(&name), stage.join(format!("{name}.sha256")));
    note!("downloading {name}");
    curl(&["-fsSL", "-o", &zip_file.display().to_string(), &url], 900)?;
    curl(
        &[
            "-fsSL",
            "-o",
            &sha_file.display().to_string(),
            &format!("{url}.sha256"),
        ],
        60,
    )?;
    ensure!(
        sha_file.metadata()?.len() < 1024,
        "the .sha256 file is too big"
    );
    install(&zip_file, &fs::read_to_string(&sha_file)?, &tag, &dir)?;
    say!("updated to {tag}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zip::tests::{build, item};
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn tags_and_versions() {
        let tag = |t: &str| tag_version(&format!("{REPO}/releases/tag/{t}\n")).ok();
        assert_eq!(tag("v0.3.2"), Some(("0.3.2".into(), [0, 3, 2])));
        assert!(tag("v0.10.0").unwrap().1 > tag("v0.9.9").unwrap().1);
        for bad in [
            "v1.2",
            "v1.2.3-rc1",
            "v1.2.3.4",
            "v1.2.x",
            "1.2.3",
            "v",
            "v1..3",
            "v1.2.3/x",
            "v-1.2.3",
        ] {
            assert!(tag(bad).is_none(), "{bad}");
        }
        for url in [
            "https://github.com/someone/unrepack/releases/tag/v1.2.3",
            "http://github.com/ArekatlaNishanthchowdary/unrepack/releases/tag/v1.2.3",
            "https://github.com/ArekatlaNishanthchowdary/unrepack/releases/latest",
            "",
        ] {
            assert!(tag_version(url).is_err(), "{url}");
        }
        assert!(parse_version(env!("CARGO_PKG_VERSION")).is_some());
    }

    #[test]
    fn sha_line_and_hash() {
        let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(parse_sha(&format!("{h} *a.zip"), "a.zip").unwrap(), h);
        assert!(parse_sha(&format!("{h} *a.zip\n"), "a.zip").is_ok());
        for bad in [
            format!("{h} *b.zip"),
            format!("{h}  a.zip"),
            format!("{} *a.zip", &h[1..]),
            format!("{h}0 *a.zip"),
            format!("{} *a.zip", h.replace('a', "g")),
            format!("{h} *a.zip\n{h} *a.zip"),
            String::new(),
        ] {
            assert!(parse_sha(&bad, "a.zip").is_err(), "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("abc");
        fs::write(&f, b"abc").unwrap();
        assert_eq!(hex(&win::sha256(&f).unwrap()), h);
    }

    const NEW: [(&str, &[u8]); 4] = [
        ("unrepack.exe", b"new cli"),
        ("unrepack-gui.exe", b"new gui"),
        ("unrepack-clshost.exe", b"new host"),
        ("README.md", b"new readme"),
    ];

    /// A folder with the old programs and a stranger, and a release zip.
    struct Fixture {
        _t: tempfile::TempDir,
        app: PathBuf,
        zip: PathBuf,
        sha: String,
    }

    fn fixture(release: &[(&str, &[u8])]) -> Fixture {
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("app");
        fs::create_dir(&app).unwrap();
        for (n, d) in [
            ("unrepack.exe", "old cli"),
            ("unrepack-gui.exe", "old gui"),
            ("unrepack-clshost.exe", "old host"),
            ("mine.txt", "mine"),
        ] {
            fs::write(app.join(n), d).unwrap();
        }
        let names: Vec<String> = release
            .iter()
            .map(|(n, _)| format!("unrepack-9.9.9-windows-x64/{n}"))
            .collect();
        let items: Vec<_> = names
            .iter()
            .zip(release)
            .map(|(n, (_, d))| item(n, d, true))
            .collect();
        let zip = t.path().join("unrepack-9.9.9-windows-x64.zip");
        fs::write(&zip, build(&items, false)).unwrap();
        let sha = format!(
            "{} *unrepack-9.9.9-windows-x64.zip",
            hex(&win::sha256(&zip).unwrap())
        );
        Fixture {
            _t: t,
            app,
            zip,
            sha,
        }
    }

    fn unchanged(app: &Path) {
        for (n, d) in [
            ("unrepack.exe", "old cli"),
            ("unrepack-gui.exe", "old gui"),
            ("unrepack-clshost.exe", "old host"),
            ("mine.txt", "mine"),
        ] {
            assert_eq!(fs::read_to_string(app.join(n)).unwrap(), d, "{n}");
        }
        assert!(!app.join("README.md").exists());
    }

    fn held(p: PathBuf) -> fs::File {
        fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(p)
            .unwrap()
    }

    #[test]
    fn one_update_at_a_time() {
        let t = tempfile::tempdir().unwrap();
        let first = lock(t.path()).unwrap();
        let e = lock(t.path()).unwrap_err().to_string();
        assert!(e.contains("another update is running"), "{e}");
        drop(first);
        drop(lock(t.path()).unwrap());
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 0, "lock file left");
        let e = lock(&t.path().join("gone")).unwrap_err().to_string();
        assert!(e.contains("can't create"), "{e}");
    }

    #[test]
    fn install_replaces_all_and_keeps_the_rest() {
        let f = fixture(&NEW);
        install(&f.zip, &f.sha, "9.9.9", &f.app).unwrap();
        for (n, d) in NEW {
            assert_eq!(fs::read(f.app.join(n)).unwrap(), d, "{n}");
        }
        assert_eq!(fs::read_to_string(f.app.join("mine.txt")).unwrap(), "mine");
        let old = f.app.join(STAGE).join("old");
        assert_eq!(
            fs::read_to_string(old.join("unrepack.exe")).unwrap(),
            "old cli"
        );
        assert!(!old.join("README.md").exists());
    }

    #[test]
    fn a_wrong_hash_or_a_missing_exe_changes_nothing() {
        let f = fixture(&NEW);
        let bad = f.sha.replacen(
            &f.sha[..1],
            if f.sha.starts_with('0') { "1" } else { "0" },
            1,
        );
        let e = format!("{:#}", install(&f.zip, &bad, "9.9.9", &f.app).unwrap_err());
        assert!(e.contains("SHA-256"), "{e}");
        unchanged(&f.app);
        assert!(!f.app.join(STAGE).exists());
        // Right hash, wrong version folder.
        let e = format!(
            "{:#}",
            install(&f.zip, &f.sha, "9.9.8", &f.app).unwrap_err()
        );
        assert!(e.contains("unrepack-9.9.8-windows-x64"), "{e}");
        unchanged(&f.app);
        let f = fixture(
            &NEW[..1]
                .iter()
                .chain(&NEW[2..])
                .copied()
                .collect::<Vec<_>>(),
        );
        let e = format!(
            "{:#}",
            install(&f.zip, &f.sha, "9.9.9", &f.app).unwrap_err()
        );
        assert!(e.contains("no unrepack-gui.exe"), "{e}");
        unchanged(&f.app);
    }

    #[test]
    fn an_unpacking_holding_the_host_stops_the_update() {
        let f = fixture(&NEW);
        let _lock = held(f.app.join(HOST));
        let e = format!(
            "{:#}",
            install(&f.zip, &f.sha, "9.9.9", &f.app).unwrap_err()
        );
        assert!(e.contains("an unpacking is running"), "{e}");
        unchanged(&f.app);
    }

    #[test]
    fn a_failure_midway_puts_everything_back() {
        let f = fixture(&NEW);
        // The host is swapped first, then the held file fails.
        let _lock = held(f.app.join("unrepack-gui.exe"));
        let e = format!(
            "{:#}",
            install(&f.zip, &f.sha, "9.9.9", &f.app).unwrap_err()
        );
        assert!(
            e.contains("can't replace unrepack-gui.exe") && e.contains("nothing was changed"),
            "{e}"
        );
        unchanged(&f.app);
    }
}
