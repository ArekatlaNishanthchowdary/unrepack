//! Runs the real binary on FreeArc archives written here, in the layout read
//! from real repack data files. Methods are `storing` and `copy`, a CLS codec
//! built from clshost/test_copy.c, so the host processes run as they would
//! with a repack's decoders. CLS tests are skipped when gcc can't build it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

fn varint(v: u64) -> Vec<u8> {
    for n in 1..=8u32 {
        if n < 8 && v >= 1u64 << (7 * n) {
            continue;
        }
        if n == 8 && v >= 1u64 << 56 {
            break;
        }
        let x = (u128::from(v) << n) | ((1u128 << (n - 1)) - 1);
        return x.to_le_bytes()[..n as usize].to_vec();
    }
    let mut out = vec![0xff];
    out.extend_from_slice(&v.to_le_bytes());
    out
}

fn descriptor(kind: u8, method: &str, data: &[u8]) -> Vec<u8> {
    let mut d = b"ArC\x01".to_vec();
    d.push(kind);
    d.extend_from_slice(method.as_bytes());
    d.push(0);
    d.extend(varint(data.len() as u64));
    d.extend(varint(data.len() as u64));
    d.extend(crc32fast::hash(data).to_le_bytes());
    let own = crc32fast::hash(&d);
    d.extend(own.to_le_bytes());
    d
}

struct File {
    dir: &'static str,
    name: &'static str,
    data: Vec<u8>,
}

/// Writes one archive: one solid block holding `files` with `method`, and an
/// empty `storing` block holding the folder entries, as repacks do.
fn write_archive(path: &Path, method: &str, files: &[File], corrupt_crc: bool) {
    let mut a = b"ArC\x01\x00\x00\x06\x07".to_vec();
    let header = a.clone();
    a.extend(descriptor(2, "storing", &header));
    let block_start = a.len() as u64;
    for f in files {
        a.extend_from_slice(&f.data);
    }
    let packed = a.len() as u64 - block_start;

    let mut dirs: Vec<&str> = vec![""];
    for f in files {
        if !dirs.contains(&f.dir) {
            dirs.push(f.dir);
        }
    }
    let folder_entries: Vec<&str> = dirs.iter().copied().filter(|d| !d.is_empty()).collect();
    let dir_start = a.len() as u64;
    let mut d = varint(2);
    d.extend(varint(folder_entries.len() as u64));
    d.extend(varint(files.len() as u64));
    for m in ["storing", method] {
        d.extend_from_slice(m.as_bytes());
        d.push(0);
    }
    d.extend(varint(dir_start - block_start));
    d.extend(varint(dir_start - block_start));
    d.extend(varint(0));
    d.extend(varint(packed));
    d.extend(varint(dirs.len() as u64));
    for dir in &dirs {
        d.extend_from_slice(dir.as_bytes());
        d.push(0);
    }
    // Folder entries are named in the root folder by their full path.
    for fe in &folder_entries {
        d.extend_from_slice(fe.as_bytes());
        d.push(0);
    }
    for f in files {
        d.extend_from_slice(f.name.as_bytes());
        d.push(0);
    }
    for _ in &folder_entries {
        d.extend(varint(0));
    }
    for f in files {
        d.extend(varint(dirs.iter().position(|x| *x == f.dir).unwrap() as u64));
    }
    for _ in &folder_entries {
        d.extend(varint(0));
    }
    for f in files {
        d.extend(varint(f.data.len() as u64));
    }
    for _ in 0..folder_entries.len() + files.len() {
        d.extend(0x6abc_0000u32.to_le_bytes());
    }
    d.extend(std::iter::repeat_n(1u8, folder_entries.len()));
    d.extend(std::iter::repeat_n(0u8, files.len()));
    for _ in &folder_entries {
        d.extend(0u32.to_le_bytes());
    }
    for (k, f) in files.iter().enumerate() {
        let mut c = crc32fast::hash(&f.data);
        if corrupt_crc && k == files.len() - 1 {
            c ^= 1;
        }
        d.extend(c.to_le_bytes());
    }
    d.push(0);
    a.extend_from_slice(&d);
    a.extend(descriptor(6, "storing", &d));

    let footer_start = a.len() as u64;
    let mut ft = varint(2);
    for (kind, start, data) in [(2u8, 0u64, &header), (6u8, dir_start, &d)] {
        ft.push(kind);
        ft.extend_from_slice(b"storing\0");
        ft.extend(varint(footer_start - start));
        ft.extend(varint(data.len() as u64));
        ft.extend(varint(data.len() as u64));
        ft.extend(crc32fast::hash(data).to_le_bytes());
    }
    ft.extend([0, 0, 0, 0]);
    a.extend_from_slice(&ft);
    a.extend(descriptor(8, "storing", &ft));
    fs::write(path, a).unwrap();
}

fn sample_files() -> Vec<File> {
    let mut big = Vec::with_capacity(3 << 20);
    let mut x = 0x1234_5678u32;
    for _ in 0..(3 << 20) {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        big.push(x as u8);
    }
    vec![
        File {
            dir: "game/data",
            name: "big.bin",
            data: big,
        },
        File {
            dir: "game",
            name: "readme.txt",
            data: b"hello".to_vec(),
        },
        File {
            dir: "game",
            name: "empty.cfg",
            data: vec![],
        },
        File {
            dir: "",
            name: "root.ini",
            data: b"[x]".to_vec(),
        },
    ]
}

/// The host and a copy codec named `cls-copy.dll`, or None without gcc.
fn decoders() -> Option<&'static (PathBuf, PathBuf)> {
    static D: OnceLock<Option<(PathBuf, PathBuf)>> = OnceLock::new();
    D.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("decoders");
        fs::create_dir_all(&dir).ok()?;
        let host = dir.join("unrepack-clshost.exe");
        let gcc = |args: &[&std::ffi::OsStr]| {
            Command::new("gcc")
                .args(args)
                .status()
                .is_ok_and(|s| s.success())
        };
        let ok = gcc(&[
            "-m32".as_ref(),
            "-O2".as_ref(),
            "-static".as_ref(),
            "-o".as_ref(),
            host.as_os_str(),
            root.join("clshost/clshost.c").as_os_str(),
        ]) && gcc(&[
            "-m32".as_ref(),
            "-O2".as_ref(),
            "-shared".as_ref(),
            "-static".as_ref(),
            "-o".as_ref(),
            dir.join("cls-copy.dll").as_os_str(),
            root.join("clshost/test_copy.c").as_os_str(),
        ]);
        if !ok {
            eprintln!("gcc -m32 unavailable; skipping CLS tests");
            return None;
        }
        Some((dir, host))
    })
    .as_ref()
}

fn unrepack(args: &[&std::ffi::OsStr]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_unrepack"))
        .args(args)
        .output()
        .unwrap()
}

fn assert_extracted(out: &Path, files: &[File]) {
    for f in files {
        let p = out.join(f.dir).join(f.name);
        assert_eq!(
            fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())),
            f.data,
            "{}",
            p.display()
        );
    }
    assert!(out.join("game/data").is_dir());
    assert!(
        !out.join(".unrepack-work").exists(),
        "work folder left behind"
    );
}

fn extract(method: &str, extra: &[&str]) -> (tempfile::TempDir, PathBuf, std::process::Output) {
    let t = tempfile::tempdir().unwrap();
    let arc = t.path().join("data1.doi");
    write_archive(&arc, method, &sample_files(), false);
    let out = t.path().join("out");
    let mut args: Vec<&std::ffi::OsStr> = vec![
        "extract".as_ref(),
        arc.as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
        "--yes".as_ref(),
    ];
    let (dir, host);
    if method != "storing" {
        (dir, host) = decoders().cloned().unwrap();
        args.extend([
            "--decoders".as_ref(),
            dir.as_os_str(),
            "--host".as_ref(),
            host.as_os_str(),
        ]);
        let o = unrepack(
            &[
                args.as_slice(),
                &extra.iter().map(|s| s.as_ref()).collect::<Vec<_>>(),
            ]
            .concat(),
        );
        return (t, arc, o);
    }
    let o = unrepack(
        &[
            args.as_slice(),
            &extra.iter().map(|s| s.as_ref()).collect::<Vec<_>>(),
        ]
        .concat(),
    );
    (t, arc, o)
}

fn ok(o: &std::process::Output) {
    assert!(
        o.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
}

/// A ZIP as Windows itself writes one (.NET's ZipArchive, deflate), in a
/// folder with an unrelated Setup.exe next to it, which must be ignored.
#[test]
fn a_zip_folder_extracts_and_is_freed_as_read() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    let files = sample_files();
    for f in &files {
        fs::create_dir_all(src.join(f.dir)).unwrap();
        fs::write(src.join(f.dir).join(f.name), &f.data).unwrap();
    }
    let dl = t.path().join("download");
    fs::create_dir_all(&dl).unwrap();
    fs::write(dl.join("Setup.exe"), b"MZ not a real installer").unwrap();
    let zip = dl.join("game.zip");
    let ps = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Compress-Archive -Path $env:SRC -DestinationPath $env:ZIP",
        ])
        .env("SRC", src.join("*"))
        .env("ZIP", &zip)
        .status()
        .unwrap();
    assert!(ps.success());
    let out = t.path().join("out");
    let o = unrepack(&[
        "extract".as_ref(),
        dl.as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
        "--free-as-read".as_ref(),
        "--yes".as_ref(),
    ]);
    ok(&o);
    assert_extracted(&out, &files);
    assert!(!zip.exists(), "zip deleted once extracted");
    assert!(dl.join("Setup.exe").exists());
    let stdout = String::from_utf8_lossy(&o.stdout);
    assert!(!stdout.contains("decoders: read"), "{stdout}");
}

#[test]
fn stored_block_extracts_and_keeps_the_archive() {
    let (t, arc, o) = extract("storing", &[]);
    ok(&o);
    assert_extracted(&t.path().join("out"), &sample_files());
    assert!(arc.exists(), "archive kept without --free-as-read");
}

#[test]
fn stored_block_freed_as_read_is_deleted_at_the_end() {
    let (t, arc, o) = extract("storing", &["--free-as-read"]);
    ok(&o);
    let stdout = String::from_utf8_lossy(&o.stdout);
    assert!(stdout.contains("measured:"), "{stdout}");
    assert_extracted(&t.path().join("out"), &sample_files());
    assert!(!arc.exists(), "archive deleted");
    assert!(
        !t.path().join("data1.doi.unrepack-consumed").exists(),
        "marker removed"
    );
}

#[test]
fn one_cls_stage_through_the_host() {
    if decoders().is_none() {
        return;
    }
    let (t, arc, o) = extract("copy", &["--free-as-read"]);
    ok(&o);
    assert_extracted(&t.path().join("out"), &sample_files());
    assert!(!arc.exists());
}

/// An extraction holds the host next to unrepack.exe open, so an update
/// can't swap it (see update.rs); the host must still start.
#[test]
fn the_host_starts_while_the_extraction_holds_it() {
    let Some((dir, host)) = decoders() else {
        return;
    };
    let t = tempfile::tempdir().unwrap();
    let app = t.path().join("app");
    fs::create_dir(&app).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_unrepack"), app.join("unrepack.exe")).unwrap();
    fs::copy(host, app.join("unrepack-clshost.exe")).unwrap();
    let arc = t.path().join("data1.doi");
    write_archive(&arc, "copy", &sample_files(), false);
    let out = t.path().join("out");
    let o = Command::new(app.join("unrepack.exe"))
        .args([
            "extract".as_ref(),
            arc.as_os_str(),
            "-o".as_ref(),
            out.as_os_str(),
        ])
        .args(["--decoders".as_ref(), dir.as_os_str(), "--yes".as_ref()])
        .output()
        .unwrap();
    ok(&o);
    assert_extracted(&out, &sample_files());
}

#[test]
fn two_cls_stages_chained() {
    if decoders().is_none() {
        return;
    }
    let (t, _, o) = extract("copy+copy:x", &["--delete-each"]);
    ok(&o);
    assert_extracted(&t.path().join("out"), &sample_files());
}

/// A stage that fails while its helper still holds the pipes (FitGirl's srep
/// shim did) must end the run at once, not hang until the helper exits.
#[test]
fn a_failing_stage_stops_the_chain() {
    if decoders().is_none() {
        return;
    }
    let t0 = std::time::Instant::now();
    let (_t, _, o) = extract("copy+copy:fail", &[]);
    assert!(!o.status.success());
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(30),
        "took {:?}",
        t0.elapsed()
    );
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("failed"), "{err}");
}

#[test]
fn a_bad_crc_stops_the_verify_pass_before_anything_is_freed() {
    let t = tempfile::tempdir().unwrap();
    let arc = t.path().join("data1.doi");
    write_archive(&arc, "storing", &sample_files(), true);
    let before = fs::read(&arc).unwrap();
    let out = t.path().join("out");
    let o = unrepack(&[
        "extract".as_ref(),
        arc.as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
        "--yes".as_ref(),
        "--free-as-read".as_ref(),
    ]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("CRC"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(fs::read(&arc).unwrap(), before, "archive untouched");
    assert!(!t.path().join("data1.doi.unrepack-consumed").exists());
    assert!(
        !out.join(".unrepack-resume").exists(),
        "nothing changed, so nothing to continue"
    );
}

#[test]
fn refusals_happen_before_anything_changes() {
    let t = tempfile::tempdir().unwrap();
    let arc = t.path().join("data1.doi");
    write_archive(&arc, "lolz", &sample_files(), false);
    let before = fs::read(&arc).unwrap();
    let out = t.path().join("out");
    let run = |extra: &[&str]| {
        let mut a: Vec<&std::ffi::OsStr> = vec![
            "extract".as_ref(),
            arc.as_os_str(),
            "-o".as_ref(),
            out.as_os_str(),
            "--yes".as_ref(),
            "--free-as-read".as_ref(),
        ];
        a.extend(extra.iter().map(|s| -> &std::ffi::OsStr { s.as_ref() }));
        unrepack(&a)
    };
    // No decoders folder for a CLS method.
    let o = run(&[]);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("--decoders"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    // A decoders folder without cls-lolz.dll.
    let empty = t.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let o = run(&["--decoders", empty.to_str().unwrap()]);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("cls-lolz.dll"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(fs::read(&arc).unwrap(), before);

    // An output file in the way.
    write_archive(&arc, "storing", &sample_files(), false);
    fs::create_dir_all(out.join("game")).unwrap();
    fs::write(out.join("game/readme.txt"), "mine").unwrap();
    let o = run(&[]);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("already exists"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(
        fs::read_to_string(out.join("game/readme.txt")).unwrap(),
        "mine"
    );

    // A marker from an earlier, interrupted run.
    fs::write(t.path().join("data1.doi.unrepack-consumed"), "x").unwrap();
    let o = run(&[]);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("partly freed"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
}

/// A DODI-style folder: `parts` says what each data file is, and two
/// language packs holding the same file extract with the later one's copy.
#[test]
fn language_packs_are_parts_and_the_later_copy_wins() {
    let t = tempfile::tempdir().unwrap();
    let pack = |name: &str, ini: &'static [u8], voice: &'static str| {
        write_archive(
            &t.path().join(name),
            "storing",
            &[
                File {
                    dir: "sound",
                    name: "desktop.ini",
                    data: ini.to_vec(),
                },
                File {
                    dir: "sound",
                    name: voice,
                    data: vec![7; 300],
                },
            ],
            false,
        );
    };
    write_archive(
        &t.path().join("data1.doi"),
        "storing",
        &sample_files(),
        false,
    );
    // As GoW's data2.doi: the base game's copy of a file each language
    // pack replaces. Sorted by name it would come after the packs.
    write_archive(
        &t.path().join("data2.doi"),
        "storing",
        &[File {
            dir: "sound",
            name: "desktop.ini",
            data: b"[base]".to_vec(),
        }],
        false,
    );
    pack("English.doi", b"[en]", "vm_enu.fsb");
    pack("French.doi", b"[fr]", "vm_fra.fsb");
    write_archive(
        &t.path().join("Artwork.doi"),
        "storing",
        &[File {
            dir: "art",
            name: "a.png",
            data: vec![1; 50],
        }],
        false,
    );

    let o = unrepack(&["parts".as_ref(), t.path().as_os_str()]);
    ok(&o);
    let s = String::from_utf8_lossy(&o.stdout);
    let lines: Vec<(&str, &str, &str)> = s
        .lines()
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f[0], f[1], f[4])
        })
        .collect();
    assert_eq!(
        lines,
        [
            ("required", "on", "data1.doi"),
            ("required", "on", "data2.doi"),
            ("optional", "on", "Artwork.doi"),
            ("language", "on", "English.doi"),
            ("language", "off", "French.doi"),
        ]
    );

    let out = t.path().join("out");
    let o = unrepack(&[
        "extract".as_ref(),
        t.path().join("data1.doi").as_os_str(),
        t.path().join("English.doi").as_os_str(),
        t.path().join("French.doi").as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
    ]);
    ok(&o);
    assert_extracted(&out, &sample_files());
    assert_eq!(fs::read(out.join("sound/desktop.ini")).unwrap(), b"[fr]");
    assert!(out.join("sound/vm_enu.fsb").is_file() && out.join("sound/vm_fra.fsb").is_file());
    assert!(!out.join("art").exists());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("French.doi's copy is kept"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );

    // The whole folder: the required files go first, so a language pack's
    // copy wins over the base game's, as with the installer.
    let all = t.path().join("all");
    ok(&unrepack(&[
        "extract".as_ref(),
        t.path().as_os_str(),
        "-o".as_ref(),
        all.as_os_str(),
    ]));
    assert_eq!(fs::read(all.join("sound/desktop.ini")).unwrap(), b"[fr]");
}

#[test]
fn list_and_check_work_on_a_folder() {
    let t = tempfile::tempdir().unwrap();
    write_archive(
        &t.path().join("data1.doi"),
        "storing",
        &sample_files(),
        false,
    );
    write_archive(
        &t.path().join("data2.doi"),
        "storing",
        &[File {
            dir: "game/data",
            name: "extra.pak",
            data: vec![9; 1000],
        }],
        false,
    );
    fs::write(t.path().join("Setup.exe"), "MZ not an archive").unwrap();
    let o = unrepack(&["list".as_ref(), t.path().join("data1.doi").as_os_str()]);
    ok(&o);
    let out = t.path().join("out");
    let o = unrepack(&[
        "extract".as_ref(),
        t.path().as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
        "--check".as_ref(),
        "--free-as-read".as_ref(),
    ]);
    ok(&o);
    let s = String::from_utf8_lossy(&o.stdout);
    assert!(s.contains("2 data file(s)") && s.contains("it fits"), "{s}");
}

/// A folder missing data2 is refused before anything is extracted or freed.
#[test]
fn a_gap_in_the_numbering_is_refused() {
    let t = tempfile::tempdir().unwrap();
    for n in ["data1.doi", "data3.doi"] {
        write_archive(&t.path().join(n), "storing", &sample_files(), false);
    }
    let before = fs::read(t.path().join("data1.doi")).unwrap();
    let out = t.path().join("out");
    let o = unrepack(&[
        "extract".as_ref(),
        t.path().as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
        "--yes".as_ref(),
        "--free-as-read".as_ref(),
    ]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success());
    assert!(
        err.contains("no data2 between data1.doi and data3.doi"),
        "{err}"
    );
    assert!(!out.exists());
    assert_eq!(fs::read(t.path().join("data1.doi")).unwrap(), before);
}

/// Zips `files` into `zip` with Windows' own Compress-Archive.
fn zip_of(files: &[File], zip: &Path) {
    let src = tempfile::tempdir().unwrap();
    for f in files {
        fs::create_dir_all(src.path().join(f.dir)).unwrap();
        fs::write(src.path().join(f.dir).join(f.name), &f.data).unwrap();
    }
    let ps = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Compress-Archive -Path $env:SRC -DestinationPath $env:ZIP",
        ])
        .env("SRC", src.path().join("*"))
        .env("ZIP", zip)
        .status()
        .unwrap();
    assert!(ps.success());
}

/// `UNREPACK_TEST_RESERVE` for --free-as-read with room to spare, so that the
/// block being decoded is kept whole, and with space low from the start.
const ROOMY: &str = "0";
const LOW: &str = "18446744073709551615";

/// Runs `args` with that reserve, stopped by `UNREPACK_TEST_CRASH=<crash>` if
/// there is one, with a checkpoint after every block.
fn run(args: &[&std::ffi::OsStr], reserve: &str, crash: Option<&str>) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_unrepack"));
    c.args(args)
        .env("UNREPACK_TEST_CHECKPOINT", "1")
        .env("UNREPACK_TEST_RESERVE", reserve);
    if let Some(x) = crash {
        c.env("UNREPACK_TEST_CRASH", x);
    }
    let o = c.output().unwrap();
    if let Some(x) = crash {
        assert!(
            !o.status.success(),
            "{x}: the run should have stopped\n{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    o
}

/// Runs `args` until `crash` stops them, and returns what running them again
/// without it gives.
fn crash_then_rerun(args: &[&std::ffi::OsStr], reserve: &str, crash: &str) -> std::process::Output {
    run(args, reserve, Some(crash));
    run(args, reserve, None)
}

/// How often --free-as-read said it started freeing what it reads.
fn said_low(o: &std::process::Output) -> usize {
    String::from_utf8_lossy(&o.stderr)
        .lines()
        .filter(|l| l.starts_with("space is low: freeing "))
        .count()
}

/// Checks that the MiB units `freed` of `now` are zeros and the rest is as in
/// `before`.
fn assert_freed(now: &Path, before: &[u8], freed: std::ops::Range<usize>) {
    let mut want = before.to_vec();
    want[freed.start << 20..freed.end << 20].fill(0);
    let now = fs::read(now).unwrap();
    assert_eq!(now.len(), want.len());
    let wrong: Vec<usize> = now
        .chunks(1 << 20)
        .zip(want.chunks(1 << 20))
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| i)
        .collect();
    assert!(wrong.is_empty(), "units {wrong:?} aren't as expected");
}

fn no_leftovers(out: &Path) {
    assert!(
        !out.join(".unrepack-resume").exists(),
        "journal left behind"
    );
    let mut stack = vec![out.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            assert!(
                !p.to_string_lossy().ends_with(".unrepack-part"),
                "{} left behind",
                p.display()
            );
            if p.is_dir() {
                stack.push(p);
            }
        }
    }
}

/// Two ZIPs (one block per entry), stopped at each step of a block and of a
/// checkpoint, in every mode: the rerun finishes the same tree.
#[test]
fn zips_resume_after_a_crash_at_every_step_in_every_mode() {
    let files = sample_files();
    let template = tempfile::tempdir().unwrap();
    zip_of(&files[..2], &template.path().join("a.zip"));
    zip_of(&files[2..], &template.path().join("b.zip"));
    // a.zip's two files are blocks 1-2 and checkpoints 1-2; b.zip's are 3-4.
    for (mode, reserve) in [
        ("--yes", ROOMY),
        ("--delete-each", ROOMY),
        ("--free-as-read", ROOMY),
        // An entry this small is only freed once all of it is read, so a stop
        // halfway loses nothing here either.
        ("--free-as-read", LOW),
        ("--free-per-block", ROOMY),
    ] {
        for crash in [
            "block:1",
            "flushed:2",
            "journaled:2",
            "block:3",
            "bytes:2000000",
        ] {
            let t = tempfile::tempdir().unwrap();
            let dl = t.path().join("download");
            fs::create_dir_all(&dl).unwrap();
            for z in ["a.zip", "b.zip"] {
                fs::copy(template.path().join(z), dl.join(z)).unwrap();
            }
            let out = t.path().join("out");
            let args: Vec<&std::ffi::OsStr> = vec![
                "extract".as_ref(),
                dl.as_os_str(),
                "-o".as_ref(),
                out.as_os_str(),
                "--yes".as_ref(),
                mode.as_ref(),
            ];
            let o = crash_then_rerun(&args, reserve, crash);
            ok(&o);
            let said = String::from_utf8_lossy(&o.stdout);
            assert!(
                said.contains(&format!(" of {} block(s) are done", files.len())),
                "{mode} {crash}: {said}"
            );
            assert_extracted(&out, &files);
            no_leftovers(&out);
            for z in ["a.zip", "b.zip"] {
                assert_eq!(dl.join(z).exists(), mode == "--yes", "{mode} {crash}: {z}");
            }
        }
    }
}

/// With room to spare, a stop inside a block, all of it read, leaves the data
/// file whole: the same copy continues, and the files the stopped run left are
/// counted as free space and replaced.
#[test]
fn with_room_to_spare_a_crash_inside_a_block_loses_nothing() {
    for method in ["storing", "copy"] {
        let mut extra: Vec<&std::ffi::OsStr> = Vec::new();
        if method == "copy" {
            let Some((dir, host)) = decoders() else {
                continue;
            };
            extra = vec![
                "--decoders".as_ref(),
                dir.as_os_str(),
                "--host".as_ref(),
                host.as_os_str(),
            ];
        }
        let t = tempfile::tempdir().unwrap();
        let arc = t.path().join("data1.doi");
        let marker = t.path().join("data1.doi.unrepack-consumed");
        write_archive(&arc, method, &sample_files(), false);
        let before = fs::read(&arc).unwrap();
        let (out, other) = (t.path().join("out"), t.path().join("other"));
        let args = |out: &'static str| -> Vec<std::ffi::OsString> {
            let mut a: Vec<std::ffi::OsString> = vec!["extract".into(), arc.clone().into()];
            a.extend(["-o".into(), t.path().join(out).into()]);
            a.extend(["--yes".into(), "--free-as-read".into()]);
            a.extend(extra.iter().map(|s| s.to_os_string()));
            a
        };
        let (to_out, to_other) = (args("out"), args("other"));
        let to_out: Vec<&std::ffi::OsStr> = to_out.iter().map(|s| s.as_os_str()).collect();
        let to_other: Vec<&std::ffi::OsStr> = to_other.iter().map(|s| s.as_os_str()).collect();

        let total: usize = sample_files().iter().map(|f| f.data.len()).sum();
        let o = run(&to_out, ROOMY, Some(&format!("bytes:{total}")));
        assert_eq!(said_low(&o), 0);
        assert!(fs::read(&arc).unwrap() == before, "{method}: not whole");
        assert!(!marker.exists(), "{method}");
        // Nothing is gone, so another extraction may have it too.
        ok(&run(
            &[&to_other[..], &["--check".as_ref()]].concat(),
            ROOMY,
            None,
        ));
        assert!(!other.join(".unrepack-resume").exists());

        // What the stopped run wrote: a whole file and one it was in.
        let (big, part) = (
            out.join("game/data/big.bin"),
            out.join("root.ini.unrepack-part"),
        );
        assert!(big.exists() && part.exists());
        fs::write(&part, vec![1; 1 << 20]).unwrap();
        fs::write(out.join("mine.txt"), "mine").unwrap();
        let count = |o: &std::process::Output| {
            ok(o);
            let s = String::from_utf8_lossy(&o.stdout);
            // 3 MiB, 5 bytes of readme.txt and the 1 MiB above.
            assert!(s.contains("4.19 MB of what counts as free"), "{s}");
        };
        count(&run(
            &[&to_out[..], &["--check".as_ref()]].concat(),
            ROOMY,
            None,
        ));
        assert!(big.exists() && part.exists(), "--check changed something");
        let o = run(&to_out, ROOMY, None);
        count(&o);
        assert_eq!(said_low(&o), 0);
        assert_extracted(&out, &sample_files());
        assert_eq!(fs::read(out.join("mine.txt")).unwrap(), b"mine");
        no_leftovers(&out);
        assert!(!arc.exists() && !marker.exists());
    }
}

/// Space runs low partway through a block: nothing is freed before that, then
/// all that was read so far, then the rest as it is read. What is before the
/// block stays, so that a rerun can open the file and name it.
#[test]
fn space_running_low_inside_a_block_frees_it_from_there_on() {
    let t = tempfile::tempdir().unwrap();
    let arc = t.path().join("data1.doi");
    let marker = t.path().join("data1.doi.unrepack-consumed");
    write_archive(&arc, "storing", &sample_files(), false);
    let before = fs::read(&arc).unwrap();
    let out = t.path().join("out");
    let args: Vec<&std::ffi::OsStr> = vec![
        "extract".as_ref(),
        arc.as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
        "--yes".as_ref(),
        "--free-as-read".as_ref(),
    ];
    // A stored block is read and written 1 MiB at a time: low once the second
    // MiB is written.
    let low = format!("{LOW}@{}", 4 << 20);
    let total: usize = sample_files().iter().map(|f| f.data.len()).sum();
    for (bytes, freed) in [(1 << 20, 0..0), (2 << 20, 1..2), (total, 1..3)] {
        let _ = fs::remove_dir_all(&out);
        let _ = fs::remove_file(&marker);
        fs::write(&arc, &before).unwrap();
        let o = run(&args, &low, Some(&format!("bytes:{bytes}")));
        assert_freed(&arc, &before, freed.clone());
        assert_eq!(said_low(&o), usize::from(!freed.is_empty()), "{bytes}");
        assert_eq!(marker.exists(), !freed.is_empty(), "{bytes}");
    }
    let o = run(&args, ROOMY, None);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("Download data1.doi again"), "{err}");
    fs::write(&arc, &before).unwrap();
    let o = run(&args, &low, None);
    ok(&o);
    assert_eq!(said_low(&o), 1);
    assert_extracted(&out, &sample_files());
    no_leftovers(&out);
    assert!(!arc.exists() && !marker.exists());
}

/// The run stops after the block's bytes were freed as they were read: the
/// rerun refuses, naming the file, and finishes once a fresh copy is there.
#[test]
fn a_block_freed_as_read_when_the_run_stopped_needs_a_fresh_copy() {
    let t = tempfile::tempdir().unwrap();
    let arc = t.path().join("data1.doi");
    write_archive(&arc, "storing", &sample_files(), false);
    let out = t.path().join("out");
    let args: Vec<&std::ffi::OsStr> = vec![
        "extract".as_ref(),
        arc.as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
        "--yes".as_ref(),
        "--free-as-read".as_ref(),
    ];
    // The whole block is read, so freed, before its last bytes are written.
    let total: usize = sample_files().iter().map(|f| f.data.len()).sum();
    let o = crash_then_rerun(&args, LOW, &format!("bytes:{total}"));
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("Download data1.doi again"), "{err}");
    write_archive(&arc, "storing", &sample_files(), false);
    ok(&run(&args, LOW, None));
    assert_extracted(&out, &sample_files());
    no_leftovers(&out);
    assert!(!arc.exists());
    assert!(!t.path().join("data1.doi.unrepack-consumed").exists());
}

/// The same stop with --free-per-block loses nothing.
#[test]
fn freed_per_block_a_crash_inside_the_block_loses_nothing() {
    let t = tempfile::tempdir().unwrap();
    let arc = t.path().join("data1.doi");
    write_archive(&arc, "storing", &sample_files(), false);
    let out = t.path().join("out");
    let args: Vec<&std::ffi::OsStr> = vec![
        "extract".as_ref(),
        arc.as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
        "--yes".as_ref(),
        "--free-per-block".as_ref(),
    ];
    let total: usize = sample_files().iter().map(|f| f.data.len()).sum();
    ok(&crash_then_rerun(&args, ROOMY, &format!("bytes:{total}")));
    assert_extracted(&out, &sample_files());
    no_leftovers(&out);
    assert!(!arc.exists());
}

/// A stopped extraction is only continued as it was started.
#[test]
fn a_rerun_another_way_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let arc = t.path().join("data1.doi");
    write_archive(&arc, "storing", &sample_files(), false);
    let other = t.path().join("other.doi");
    write_archive(&other, "storing", &sample_files(), false);
    let out = t.path().join("out");
    let run = |input: &Path, extra: &[&str], crash: Option<&str>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_unrepack"));
        c.arg("extract").arg(input).arg("-o").arg(&out).arg("--yes");
        c.args(extra);
        if let Some(x) = crash {
            c.env("UNREPACK_TEST_CRASH", x);
        }
        c.output().unwrap()
    };
    assert!(!run(&arc, &[], Some("bytes:1000")).status.success());
    let o = run(&arc, &["--delete-each"], None);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("run it again the same way"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let o = run(&other, &[], None);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("other data files"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    ok(&run(&arc, &[], None));
    assert_extracted(&out, &sample_files());
    no_leftovers(&out);
}

/// A ZIP's entries are blocks of their own: stopped partway with
/// --free-as-read and nothing journaled, the freed entries are found on disk
/// and the rest continue, with no fresh copy needed.
#[test]
fn a_zip_freed_as_read_continues_after_a_crash() {
    let files = six_files();
    for reserve in [ROOMY, LOW] {
        let t = tempfile::tempdir().unwrap();
        let dl = t.path().join("download");
        fs::create_dir_all(&dl).unwrap();
        let zip = dl.join("game.zip");
        zip_of(&files, &zip);
        let out = t.path().join("out");
        let run = |crash: Option<&str>| {
            let mut c = Command::new(env!("CARGO_BIN_EXE_unrepack"));
            c.arg("extract").arg(&dl).arg("-o").arg(&out);
            c.args(["--yes", "--free-as-read"]);
            c.env("UNREPACK_TEST_RESERVE", reserve);
            if let Some(x) = crash {
                c.env("UNREPACK_TEST_CRASH", x);
            }
            c.output().unwrap()
        };
        assert!(!run(Some("block:4")).status.success());
        let o = run(None);
        ok(&o);
        // Once per data file, not once per entry.
        assert_eq!(said_low(&o), usize::from(reserve == LOW));
        assert_extracted(&out, &files);
        no_leftovers(&out);
        assert!(!zip.exists());
    }
}

/// With room to spare, only the entry being decoded is held back: those done
/// are freed, also the ones a fresh copy brings back.
#[test]
fn finished_blocks_are_freed_while_the_current_one_is_whole() {
    let files = six_files();
    let t = tempfile::tempdir().unwrap();
    let zip = t.path().join("game.zip");
    zip_of(&files, &zip);
    let before = fs::read(&zip).unwrap();
    let out = t.path().join("out");
    let args: Vec<&std::ffi::OsStr> = vec![
        "extract".as_ref(),
        zip.as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
        "--yes".as_ref(),
        "--free-as-read".as_ref(),
    ];
    // In the fourth entry of 1.5 MiB: the first three end in the fifth MiB.
    run(&args, ROOMY, Some("bytes:5000000"));
    assert_freed(&zip, &before, 1..4);
    assert!(t.path().join("game.zip.unrepack-consumed").exists());
    fs::write(&zip, &before).unwrap();
    let o = run(&args, ROOMY, Some("bytes:1"));
    assert_eq!(said_low(&o), 0);
    assert_freed(&zip, &before, 1..4);
    ok(&run(&args, ROOMY, None));
    assert_extracted(&out, &files);
    no_leftovers(&out);
    assert!(!zip.exists());
}

/// Six files of 1.5 MiB that don't compress.
fn six_files() -> Vec<File> {
    const NAMES: [&str; 6] = ["f0.bin", "f1.bin", "f2.bin", "f3.bin", "f4.bin", "f5.bin"];
    NAMES
        .iter()
        .enumerate()
        .map(|(k, name)| {
            let mut x = 0x9e37_79b9u32 ^ k as u32;
            let data = (0..3 << 19)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as u8
                })
                .collect();
            File {
                dir: "game/data",
                name,
                data,
            }
        })
        .collect()
}

/// `unrepack check` on a game folder with a FitGirl-style list: two files of
/// one name apart, one damaged, one missing, and more than 20 missing.
#[test]
fn check_names_each_bad_file_and_exits_with_an_error() {
    let t = tempfile::tempdir().unwrap();
    let g = t.path();
    fs::create_dir_all(g.join("_Redist")).unwrap();
    fs::create_dir_all(g.join("steam")).unwrap();
    fs::create_dir_all(g.join("platform/steam")).unwrap();
    fs::write(g.join("steam/PBZ.exe"), b"abc").unwrap();
    fs::write(g.join("platform/steam/PBZ.exe"), b"abd").unwrap();
    let abc = "900150983cd24fb0d6963f7d28e17f72";
    let mut list = format!(
        "; comment\r\n{abc} *..\\steam\\PBZ.exe\r\n{abc} *..\\platform\\steam\\PBZ.exe\r\n"
    );
    let o = unrepack(&["check".as_ref(), g.as_os_str()]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("error: no MD5 list in"));
    fs::write(g.join("_Redist/fitgirl.md5"), &list).unwrap();
    let o = unrepack(&["check".as_ref(), g.as_os_str()]);
    let (s, e) = (
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr),
    );
    assert!(!o.status.success());
    assert_eq!(s.trim(), "damaged: platform\\steam\\PBZ.exe", "{s}");
    assert!(
        e.contains("error: 1 of 2 files don't match the repack's MD5 list"),
        "{e}"
    );
    fs::write(g.join("platform/steam/PBZ.exe"), b"abc").unwrap();
    let o = unrepack(&["check".as_ref(), g.as_os_str()]);
    ok(&o);
    assert_eq!(
        String::from_utf8_lossy(&o.stdout).trim(),
        "all 2 files match the repack's MD5 list"
    );
    for i in 0..22 {
        list += &format!("{abc} *..\\gone{i}.bin\r\n");
    }
    fs::write(g.join("_Redist/fitgirl.md5"), &list).unwrap();
    let o = unrepack(&["check".as_ref(), g.as_os_str()]);
    let s = String::from_utf8_lossy(&o.stdout);
    assert!(!o.status.success());
    assert_eq!(s.matches("missing: gone").count(), 20, "{s}");
    assert!(s.trim_end().ends_with("and 2 more"), "{s}");
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("error: 22 of 24 files don't match"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    // A path out of the game folder is refused, naming the line.
    fs::write(
        g.join("_Redist/fitgirl.md5"),
        format!("{abc} *..\\..\\x\r\n"),
    )
    .unwrap();
    let o = unrepack(&["check".as_ref(), g.as_os_str()]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("line 1"));
}

/// Without a Setup.exe saying where the game is, the largest .exe is offered
/// as a guess.
#[test]
fn an_extraction_without_setup_guesses_the_exe() {
    let t = tempfile::tempdir().unwrap();
    let arc = t.path().join("data1.doi");
    write_archive(
        &arc,
        "storing",
        &[
            File {
                dir: "game",
                name: "Game.exe",
                data: vec![1; 5000],
            },
            File {
                dir: "game",
                name: "unins000.exe",
                data: vec![1; 9000],
            },
        ],
        false,
    );
    let out = t.path().join("out");
    let o = unrepack(&[
        "extract".as_ref(),
        arc.as_os_str(),
        "-o".as_ref(),
        out.as_os_str(),
        "--yes".as_ref(),
    ]);
    ok(&o);
    let s = String::from_utf8_lossy(&o.stdout);
    let last = s.lines().last().unwrap();
    assert!(
        last.starts_with("game (a guess): ") && last.ends_with("Game.exe"),
        "{s}"
    );
}
