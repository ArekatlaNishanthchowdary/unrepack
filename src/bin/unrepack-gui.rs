//! unrepack-gui: a window over `unrepack.exe` for people who don't use a
//! command line. It runs the CLI next to it as a hidden child process and
//! shows its output, so every check and refusal is the CLI's own.
//! ponytail: no shared library with the CLI; the child process is the API.

#![windows_subsystem = "windows"]

#[path = "../setup.rs"]
mod setup;

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_LOG: usize = 5000;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Keep,
    DeleteEach,
    FreeAsRead,
    /// Full space saver with "free each block only once its files are saved".
    FreePerBlock,
}

/// One data file, as `unrepack parts` describes it.
#[derive(Clone, PartialEq, Debug)]
struct Part {
    kind: String,
    on: bool,
    unpacked: u64,
    name: String,
}

/// `unrepack parts` output: kind, on/off, packed, unpacked, name per line.
fn parse_parts(text: &str) -> Vec<Part> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.trim_end_matches('\r').splitn(5, '\t').collect();
            let [kind, on, _, unpacked, name] = f.as_slice() else {
                return None;
            };
            Some(Part {
                kind: kind.to_string(),
                on: *on == "on",
                unpacked: unpacked.parse().ok()?,
                name: name.to_string(),
            })
        })
        .collect()
}

/// What to extract: the folder when every part is ticked (or none are
/// known), else the ticked data files by name.
fn inputs(repack: &str, parts: &[Part]) -> Vec<String> {
    if parts.iter().all(|p| p.on) {
        return vec![repack.into()];
    }
    parts
        .iter()
        .filter(|p| p.on)
        .map(|p| Path::new(repack).join(&p.name).display().to_string())
        .collect()
}

/// The CLI's arguments for one run. `--yes` because the window asks instead.
fn cli_args(inputs: &[String], out: &str, decoders: &str, mode: Mode, check: bool) -> Vec<String> {
    let mut a: Vec<String> = vec!["extract".into()];
    a.extend(inputs.iter().cloned());
    a.extend(["-o".into(), out.into()]);
    if !decoders.is_empty() {
        a.extend(["--decoders".into(), decoders.into()]);
    }
    a.push(
        match mode {
            // Nothing can be lost when the repack is kept, and extracting
            // checks every CRC anyway, so skip the separate checking pass.
            Mode::Keep => "--no-verify",
            Mode::DeleteEach => "--delete-each",
            Mode::FreeAsRead => "--free-as-read",
            Mode::FreePerBlock => "--free-per-block",
        }
        .into(),
    );
    a.push(if check { "--check" } else { "--yes" }.into());
    a
}

/// `@progress <phase> <done> <total>`, which the CLI prints once a second
/// when `UNREPACK_GUI` is set.
fn parse_progress(line: &str) -> Option<(String, u64, u64)> {
    let mut it = line.strip_prefix("@progress ")?.split_whitespace();
    let phase = it.next()?.to_string();
    Some((phase, it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

/// Whether the data file being read is freed as it is read, after this line
/// of the CLI's: from when space runs low until the next data file starts. A
/// decoder's own `extracting x` doesn't count.
fn freeing_after(low: bool, line: &str) -> bool {
    let next = line
        .strip_prefix("extracting ")
        .is_some_and(|f| Path::new(f).is_absolute());
    line.starts_with("space is low: freeing ") || (low && !next)
}

/// The game's .exe, as the CLI's `game:` line says it.
#[derive(Debug, PartialEq)]
struct GameExe {
    path: PathBuf,
    params: String,
    dir: String,
    name: String,
    /// Setup didn't declare it: the CLI picked the largest .exe.
    guess: bool,
}

/// `game: <path>[TAB<parameters>TAB<working folder>TAB<icon name>]`, or
/// `game (a guess): <path>`.
fn parse_game(line: &str) -> Option<GameExe> {
    let (guess, rest) = match line.strip_prefix("game: ") {
        Some(r) => (false, r),
        None => (true, line.strip_prefix("game (a guess): ")?),
    };
    let mut f = rest.splitn(4, '\t');
    let path = PathBuf::from(f.next().filter(|p| !p.is_empty())?);
    let mut next = || f.next().unwrap_or("").to_string();
    Some(GameExe {
        path,
        params: next(),
        dir: next(),
        name: next(),
        guess,
    })
}

/// A shortcut's file name from `name`: no characters Windows forbids in file
/// names, no dots or spaces at the ends.
fn shortcut_name(name: &str, fallback: &str) -> String {
    let clean = |s: &str| {
        s.replace(|c: char| c.is_control() || "<>:\"/\\|?*".contains(c), "")
            .trim_matches([' ', '.'])
            .to_string()
    };
    [name, fallback]
        .iter()
        .map(|s| clean(s))
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| "Game".into())
}

/// Makes the shortcut to `g` in `folder` (the user's Desktop when None) and
/// returns what to tell the user. The values go to PowerShell in environment
/// variables, so no quoting of them is needed; the script has none of them in
/// it. A shortcut of that name that points elsewhere is left alone: the new
/// one is "Name (2)". ponytail: waits for PowerShell on the UI thread, like
/// the Defender prompt.
fn create_shortcut(folder: Option<&Path>, g: &GameExe) -> Result<String, String> {
    const SCRIPT: &str = "$ErrorActionPreference='Stop'; \
        [Console]::OutputEncoding=[Text.Encoding]::UTF8; \
        $d=$env:UNREPACK_FOLDER; if(-not $d){$d=[Environment]::GetFolderPath('Desktop')}; \
        $w=New-Object -ComObject WScript.Shell; $n=$env:UNREPACK_NAME; \
        $p=Join-Path $d ($n+'.lnk'); $i=2; \
        while(Test-Path -LiteralPath $p){ $o=$w.CreateShortcut($p); \
        if($o.TargetPath -eq $env:UNREPACK_TARGET -and $o.Arguments -eq $env:UNREPACK_ARGS){ \
        Write-Output ('has '+$p); exit 0 }; $p=Join-Path $d ($n+' ('+$i+').lnk'); $i++ }; \
        $s=$w.CreateShortcut($p); $s.TargetPath=$env:UNREPACK_TARGET; \
        $s.Arguments=$env:UNREPACK_ARGS; $s.WorkingDirectory=$env:UNREPACK_DIR; $s.Save(); \
        Write-Output ('made '+$p)";
    let exe_dir = g.path.parent().unwrap_or(Path::new("."));
    let fallback = exe_dir
        .ancestors()
        .find_map(|a| a.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = if g.dir.is_empty() {
        exe_dir.as_os_str().to_owned()
    } else {
        g.dir.clone().into()
    };
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let ps = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut cmd = Command::new(ps);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-Command",
        SCRIPT,
    ])
    .env("UNREPACK_NAME", shortcut_name(&g.name, &fallback))
    .env("UNREPACK_TARGET", &g.path)
    .env("UNREPACK_ARGS", &g.params)
    .env("UNREPACK_DIR", dir)
    .env_remove("UNREPACK_FOLDER")
    .stdin(Stdio::null())
    .creation_flags(CREATE_NO_WINDOW);
    if let Some(f) = folder {
        cmd.env("UNREPACK_FOLDER", f);
    }
    let o = cmd
        .output()
        .map_err(|e| format!("Couldn't start PowerShell to make the shortcut: {e}"))?;
    let out = String::from_utf8_lossy(&o.stdout);
    match (o.status.success(), out.trim().split_once(' ')) {
        (true, Some(("made", p))) => Ok(format!("Shortcut made: {p}")),
        (true, Some(("has", p))) => Ok(format!("The shortcut is already there: {p}")),
        _ => Err(format!(
            "Couldn't make the shortcut: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
    }
}

fn human(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut u) = (b as f64, 0);
    while v >= 1000.0 && u < 4 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 {
        format!("{b} B")
    } else {
        format!("{v:.2} {}", U[u])
    }
}

const OK_GREEN: Color32 = Color32::from_rgb(60, 170, 90);

/// Roomier spacing, rounder corners and slightly larger text than egui's defaults.
fn theme(ctx: &egui::Context) {
    use egui::{FontId, TextStyle};
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.indent = 26.0;
        for (t, size) in [
            (TextStyle::Heading, 22.0),
            (TextStyle::Body, 14.0),
            (TextStyle::Button, 14.0),
            (TextStyle::Small, 11.5),
        ] {
            let family = s.text_styles[&t].family.clone();
            s.text_styles.insert(t, FontId::new(size, family));
        }
        let w = &mut s.visuals.widgets;
        for v in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            v.corner_radius = 6.into();
        }
    });
}

/// A titled section on a slightly raised background.
fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style())
        .fill(ui.visuals().faint_bg_color)
        .inner_margin(12)
        .corner_radius(8)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).strong().size(15.0));
            ui.add_space(2.0);
            add(ui);
        });
}

/// A tinted box for a warning or a result.
fn banner(ui: &mut egui::Ui, color: Color32, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .stroke((1.0, color.gamma_multiply(0.6)))
        .inner_margin(10)
        .corner_radius(8)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn is_admin() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain([0]).collect()
}

/// The PowerShell that has Defender skip unrepack's programs (`dir` holds
/// them) and the repack folder.
fn defender_command(dir: &Path, repack: &Path) -> String {
    let q = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "''"));
    let exes = ["unrepack-gui.exe", "unrepack.exe", "unrepack-clshost.exe"]
        .map(|e| q(&dir.join(e)))
        .join(",");
    format!(
        "$ErrorActionPreference='Stop'; Add-MpPreference -ExclusionProcess {exes} -ExclusionPath {}",
        q(repack)
    )
}

/// Adds the Defender exclusions through an administrator prompt. Ok(false):
/// the user said no to the prompt. ponytail: waits on the UI thread; the
/// prompt is modal anyway and PowerShell takes a second or two after it.
fn defender_exclude(repack: &Path) -> Result<bool, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, INFINITE, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let cmd = defender_command(exe.parent().unwrap_or(Path::new(".")), repack);
    let params = format!("-NoProfile -NonInteractive -WindowStyle Hidden -Command \"{cmd}\"");
    let (verb, file, params) = (
        wide("runas".as_ref()),
        wide("powershell.exe".as_ref()),
        wide(params.as_ref()),
    );
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = 0; // SW_HIDE
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let e = std::io::Error::last_os_error();
        return match e.raw_os_error() {
            Some(c) if c as u32 == ERROR_CANCELLED => Ok(false),
            _ => Err(e.to_string()),
        };
    }
    let mut code = 1u32;
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
    }
    if code == 0 {
        Ok(true)
    } else {
        Err(format!(
            "Windows Defender didn't take the exclusion (PowerShell exited with {code}). \
             Another antivirus may be in charge, or your organisation manages Defender."
        ))
    }
}

fn restart_as_admin() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let (verb, file) = (wide("runas".as_ref()), wide(exe.as_os_str()));
    let r = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    r as usize > 32
}

/// What the window does about a release newer than this one.
#[derive(Debug, PartialEq)]
enum UpdatePlan {
    Nothing,
    /// Nothing is started yet: install it right away.
    Install,
    /// The user has begun: say so, and let them choose when.
    Offer,
}

fn update_plan(newer: bool, untouched: bool) -> UpdatePlan {
    match (newer, untouched) {
        (false, _) => UpdatePlan::Nothing,
        (true, true) => UpdatePlan::Install,
        (true, false) => UpdatePlan::Offer,
    }
}

/// The version in `unrepack update --check`'s `update available: X.Y.Z`.
fn parse_check(out: &str) -> Option<String> {
    let v = out
        .lines()
        .find_map(|l| l.trim().strip_prefix("update available: "))?;
    (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')).then(|| v.into())
}

/// Runs `unrepack.exe <args>` hidden on a thread: its output, or its
/// `error: ` text if it fails.
fn spawn_cli(
    exe: PathBuf,
    args: &'static [&'static str],
    ctx: &egui::Context,
) -> Receiver<Result<String, String>> {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let r = Command::new(exe)
            .args(args)
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| e.to_string())
            .and_then(|o| {
                let out = String::from_utf8_lossy(&o.stdout).into_owned();
                if o.status.success() {
                    return Ok(out);
                }
                let err = String::from_utf8_lossy(&o.stderr);
                Err(err
                    .lines()
                    .rev()
                    .find_map(|l| l.strip_prefix("error: "))
                    .unwrap_or("unrepack failed")
                    .to_string())
            });
        let _ = tx.send(r);
        ctx.request_repaint();
    });
    rx
}

enum Update {
    None,
    /// A newer version, for the user to accept.
    Offer(String),
    Installing(String),
    Failed(String),
}

struct Run {
    child: Child,
    rx: Receiver<String>,
    check_only: bool,
    mode: Mode,
    /// Space ran low: the data file being read is freed as it is read.
    low: bool,
    /// The game is unpacked; only its check may still be running.
    done: bool,
    stopped: bool,
    exited: Option<bool>,
    pipes_closed: bool,
}

enum Outcome {
    Ok(String),
    Failed(String),
    Stopped(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Extract,
    Stop,
    Close,
    Defender,
}

struct App {
    repack: String,
    /// The repack's data files, read for the folder in `parts_for`.
    parts: Vec<Part>,
    parts_for: String,
    installers: Vec<PathBuf>,
    installer: Option<String>,
    out: String,
    decoders: String,
    mode: Mode,
    log: Vec<String>,
    progress: Option<(String, u64, u64)>,
    run: Option<Run>,
    outcome: Option<Outcome>,
    ask: Option<Ask>,
    closing: bool,
    admin: bool,
    /// The last run unpacked the game, so there is a folder to open.
    unpacked: bool,
    /// Where the last run says the game's .exe is.
    game: Option<GameExe>,
    /// This program, as found at start: a swap by an update must not move it.
    exe: Option<PathBuf>,
    update: Update,
    check_rx: Option<Receiver<Result<String, String>>>,
    install_rx: Option<Receiver<Result<String, String>>>,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let exe = std::env::current_exe().ok();
        // A failed check (offline, GitHub down) is silent.
        let check_rx = exe
            .as_ref()
            .filter(|_| std::env::var_os("UNREPACK_NO_UPDATE").is_none())
            .map(|e| {
                spawn_cli(
                    e.with_file_name("unrepack.exe"),
                    &["update", "--check"],
                    ctx,
                )
            });
        App {
            repack: String::new(),
            parts: Vec::new(),
            parts_for: String::new(),
            installers: Vec::new(),
            installer: None,
            out: String::new(),
            decoders: String::new(),
            mode: Mode::Keep,
            log: Vec::new(),
            progress: None,
            run: None,
            outcome: None,
            ask: None,
            closing: false,
            admin: is_admin(),
            unpacked: false,
            game: None,
            exe,
            update: Update::None,
            check_rx,
            install_rx: None,
        }
    }

    /// Nothing run, asked or chosen yet.
    fn untouched(&self) -> bool {
        self.run.is_none()
            && self.ask.is_none()
            && self.repack.trim().is_empty()
            && self.out.trim().is_empty()
    }

    fn installing(&self) -> bool {
        matches!(self.update, Update::Installing(_))
    }

    /// Runs `unrepack update`. ponytail: a run can't start meanwhile (the
    /// buttons are off), and the CLI finishes by itself if the window closes.
    fn install(&mut self, ctx: &egui::Context, version: String) {
        if let Some(exe) = &self.exe {
            self.install_rx = Some(spawn_cli(
                exe.with_file_name("unrepack.exe"),
                &["update"],
                ctx,
            ));
            self.update = Update::Installing(version);
        }
    }

    /// Takes in the version check, and the install that follows it.
    fn poll_update(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.check_rx
            && let r = rx.try_recv()
            && !matches!(r, Err(TryRecvError::Empty))
        {
            self.check_rx = None;
            let v = r.ok().and_then(Result::ok).as_deref().and_then(parse_check);
            let plan = update_plan(v.is_some(), self.untouched());
            if let Some(v) = v {
                match plan {
                    UpdatePlan::Install => self.install(ctx, v),
                    _ => self.update = Update::Offer(v),
                }
            }
        }
        if let Some(rx) = &self.install_rx
            && let r = rx.try_recv()
            && !matches!(r, Err(TryRecvError::Empty))
        {
            self.install_rx = None;
            let Update::Installing(v) = std::mem::replace(&mut self.update, Update::None) else {
                return;
            };
            match r.map_err(|e| e.to_string()).and_then(|r| r) {
                Err(e) => self.update = Update::Failed(format!("Update failed: {e}")),
                // The new program, with the check off so a bad release can't loop.
                Ok(_) => match self
                    .exe
                    .as_ref()
                    .map(|e| Command::new(e).env("UNREPACK_NO_UPDATE", "1").spawn())
                {
                    Some(Ok(_)) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    _ => {
                        self.update = Update::Failed(format!(
                            "Updated to {v}, but unrepack-gui.exe didn't start again. Start it yourself."
                        ))
                    }
                },
            }
        }
    }

    fn picked_repack(&mut self, dir: &Path) {
        self.repack = dir.display().to_string();
        if self.out.is_empty() {
            // "Game [DODI Repack]" -> "Game", next to the repack: the same
            // drive, so freeing the repack helps.
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let name = name.split(" [").next().unwrap_or(&name).trim().to_string();
            if let Some(parent) = dir.parent().filter(|_| !name.is_empty()) {
                self.out = parent
                    .join(format!("{name} (unpacked)"))
                    .display()
                    .to_string();
            }
        }
    }

    /// Reads the repack's parts when the folder changes. ponytail: runs the
    /// CLI on the UI thread; it reads only the indexes, which takes moments.
    fn refresh_parts(&mut self) {
        let dir = self.repack.trim().to_string();
        if dir == self.parts_for {
            return;
        }
        self.parts_for = dir.clone();
        self.installer = None;
        self.installers = setup::candidates(Path::new(&dir));
        self.parts.clear();
        if !Path::new(&dir).is_dir() {
            return;
        }
        let Ok(exe) = std::env::current_exe().map(|e| e.with_file_name("unrepack.exe")) else {
            return;
        };
        if let Ok(o) = Command::new(exe)
            .args(["parts", &dir])
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            self.parts = parse_parts(&String::from_utf8_lossy(&o.stdout));
        }
    }

    fn parts_card(&mut self, ui: &mut egui::Ui) {
        if self.parts.iter().all(|p| p.kind == "required") {
            return;
        }
        card(ui, "What to install", |ui| {
            let base: u64 = self
                .parts
                .iter()
                .filter(|p| p.kind == "required")
                .map(|p| p.unpacked)
                .sum();
            ui.label(
                RichText::new(format!(
                    "The game itself always installs ({}).",
                    human(base)
                ))
                .weak(),
            );
            for (kind, title) in [("language", "Languages"), ("optional", "Extras")] {
                if !self.parts.iter().any(|p| p.kind == kind) {
                    continue;
                }
                ui.label(RichText::new(title).strong());
                ui.horizontal_wrapped(|ui| {
                    for p in self.parts.iter_mut().filter(|p| p.kind == kind) {
                        let stem = p.name.rsplit_once('.').map_or(p.name.as_str(), |(s, _)| s);
                        let label = format!("{} ({})", stem.replace('_', " "), human(p.unpacked));
                        ui.checkbox(&mut p.on, label);
                    }
                });
            }
        });
    }

    fn start(&mut self, ctx: &egui::Context, check: bool) {
        if self.installing() {
            return;
        }
        if self.repack.trim().is_empty() || self.out.trim().is_empty() {
            self.outcome = Some(Outcome::Failed(
                "Choose the repack folder and where to install first.".into(),
            ));
            return;
        }
        self.refresh_parts();
        let mut args = cli_args(
            &inputs(self.repack.trim(), &self.parts),
            self.out.trim(),
            self.decoders.trim(),
            self.mode,
            check,
        );
        if self.decoders.trim().is_empty()
            && let Some(name) = &self.installer
        {
            args.extend(["--setup".into(), name.clone()]);
        }
        self.log.clear();
        self.progress = None;
        self.outcome = None;
        self.unpacked = false;
        self.game = None;
        let exe = match std::env::current_exe() {
            Ok(e) => e.with_file_name("unrepack.exe"),
            Err(e) => {
                self.outcome = Some(Outcome::Failed(e.to_string()));
                return;
            }
        };
        let spawned = Command::new(&exe)
            .args(&args)
            .env("UNREPACK_GUI", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A console without a window: decoders the CLI starts share it,
            // so none of them flashes a window either.
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                self.outcome = Some(Outcome::Failed(format!(
                    "Can't start {}: {e}. Keep unrepack-gui.exe next to unrepack.exe.",
                    exe.display()
                )));
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        let pipes: [Option<Box<dyn Read + Send>>; 2] = [
            child.stdout.take().map(|s| Box::new(s) as _),
            child.stderr.take().map(|s| Box::new(s) as _),
        ];
        for mut pipe in pipes.into_iter().flatten() {
            let (tx, ctx) = (tx.clone(), ctx.clone());
            // Bytes, not lines: relayed decoder output may not be UTF-8, and
            // a reader that stops would leave the pipe full and hang the CLI.
            std::thread::spawn(move || {
                let (mut buf, mut line) = ([0u8; 8192], Vec::new());
                while let Ok(n) = pipe.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    for &b in &buf[..n] {
                        if b == b'\n' || b == b'\r' {
                            if !line.is_empty() {
                                let _ = tx.send(String::from_utf8_lossy(&line).into_owned());
                                line.clear();
                            }
                        } else {
                            line.push(b);
                        }
                    }
                    ctx.request_repaint();
                }
                if !line.is_empty() {
                    let _ = tx.send(String::from_utf8_lossy(&line).into_owned());
                }
                ctx.request_repaint();
            });
        }
        self.run = Some(Run {
            child,
            rx,
            check_only: check,
            mode: self.mode,
            low: false,
            done: false,
            stopped: false,
            exited: None,
            pipes_closed: false,
        });
    }

    /// Takes in the CLI's output and notices when it has finished.
    fn poll(&mut self) {
        let Some(run) = self.run.as_mut() else { return };
        loop {
            match run.rx.try_recv() {
                Ok(line) => {
                    if let Some(p) = parse_progress(&line) {
                        self.progress = Some(p);
                        continue;
                    }
                    // What decoders print comes before this line, so only
                    // the CLI's own `game:` line counts.
                    run.done |= line.starts_with("done: ");
                    if run.done
                        && self.game.is_none()
                        && let Some(mut g) = parse_game(&line)
                    {
                        if g.name.is_empty() {
                            g.name = Path::new(self.out.trim())
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                        }
                        self.game = Some(g);
                    }
                    run.low = !run.done && freeing_after(run.low, &line);
                    self.log.push(line);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    run.pipes_closed = true;
                    break;
                }
            }
        }
        if self.log.len() > MAX_LOG {
            self.log.drain(..self.log.len() - MAX_LOG);
        }
        if run.exited.is_none()
            && let Ok(Some(status)) = run.child.try_wait()
        {
            run.exited = Some(status.success());
        }
        let (Some(ok), true) = (run.exited, run.pipes_closed) else {
            return;
        };
        let last = |prefix: &str| {
            self.log
                .iter()
                .rev()
                .find(|l| l.starts_with(prefix))
                .cloned()
        };
        self.outcome = Some(if run.stopped && run.done {
            self.unpacked = true;
            Outcome::Stopped("The game is unpacked. Only its check was stopped.".into())
        } else if run.stopped {
            let mut msg = "Stopped.".to_string();
            if !run.check_only {
                msg += " Press Unpack again, with the same repack, folder and choices, to continue \
                         where it stopped.";
                if run.mode == Mode::FreeAsRead && run.low {
                    msg += " The data file being read was partly freed: if so, unrepack names it, \
                             to download again.";
                }
            }
            Outcome::Stopped(msg)
        } else if ok && run.check_only {
            Outcome::Ok(last("it ").map_or("Checked.".into(), |l| match l.as_str() {
                "it fits" => "It fits. Nothing was changed.".into(),
                "it does not fit" => "It does not fit on this drive. Nothing was changed.".into(),
                _ => l,
            }))
        } else if ok {
            self.unpacked = true;
            // The last progress line comes up to a second before the end.
            if let Some(p) = self.progress.as_mut() {
                p.1 = p.2;
            }
            Outcome::Ok(last("done: ").map_or("Done.".into(), |l| format!("Done: {}", &l[6..])))
        } else {
            let mut err = last("error: ")
                .map_or("unrepack failed; see the log below.".into(), |l| {
                    l[7..].to_string()
                });
            if !self.admin && self.log.iter().any(|l| l.contains("CLS error")) {
                err += "\nThe decoders failed without administrator rights: restart as administrator and try again.";
            }
            // The game is unpacked, but its check failed.
            self.unpacked = run.done;
            Outcome::Failed(err)
        });
        if !ok || run.stopped {
            self.progress = None;
        }
        self.run = None;
    }

    fn stop(&mut self) {
        if let Some(run) = self.run.as_mut() {
            run.stopped = true;
            // The CLI's decoders are in a kill-on-close job, so they go too.
            let _ = run.child.kill();
        }
    }

    /// Stopping now loses part of the data file being read: space ran low,
    /// so it is being freed. Until then it is whole.
    fn stop_destroys(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| !r.check_only && r.mode == Mode::FreeAsRead && r.low)
    }

    fn folder_row(
        ui: &mut egui::Ui,
        label: &str,
        value: &mut String,
    ) -> Option<std::path::PathBuf> {
        ui.horizontal(|ui| {
            ui.add_sized([132.0, 24.0], egui::Label::new(label));
            ui.add(
                egui::TextEdit::singleline(value)
                    // Room for the Browse button and the gap before it.
                    .desired_width((ui.available_width() - 96.0).max(120.0)),
            );
            ui.button("Browse…")
                .clicked()
                .then(|| rfd::FileDialog::new().pick_folder())
                .flatten()
        })
        .inner
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let running = self.run.is_some();
        let installing = self.installing();
        ui.heading(RichText::new("unrepack").strong());
        ui.label(
            RichText::new(
                "Unpack a FreeArc game repack (DODI, FitGirl and similar) without its installer.",
            )
            .weak(),
        );
        ui.add_space(4.0);

        let info = ui.visuals().hyperlink_color;
        match &self.update {
            Update::None => {}
            Update::Installing(v) => banner(ui, info, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(format!("Updating to {v}…"))
                            .color(info)
                            .strong(),
                    );
                });
            }),
            Update::Offer(v) => {
                let v = v.clone();
                banner(ui, info, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("Version {v} is out."))
                                .color(info)
                                .strong(),
                        );
                        if ui
                            .add_enabled(!running, egui::Button::new("Update and restart"))
                            .clicked()
                        {
                            self.install(&ctx, v);
                        }
                    });
                });
            }
            Update::Failed(m) => {
                let err = ui.visuals().error_fg_color;
                banner(ui, err, |ui| {
                    ui.label(RichText::new(m).color(err).strong());
                });
            }
        }

        if !self.admin {
            let warn = ui.visuals().warn_fg_color;
            banner(ui, warn, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("⚠ Not running as administrator.")
                            .color(warn)
                            .strong(),
                    );
                    ui.label("The repacks' decoders need it to unpack; Check space works without.");
                    if ui
                        .add_enabled(
                            !running && !installing,
                            egui::Button::new("Restart as administrator"),
                        )
                        .clicked()
                        && restart_as_admin()
                    {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            });
        }

        ui.add_enabled_ui(!running, |ui| {
            card(ui, "Folders", |ui| {
                if let Some(d) = Self::folder_row(ui, "Repack folder", &mut self.repack) {
                    self.picked_repack(&d);
                }
                if let Some(d) = Self::folder_row(ui, "Install to", &mut self.out) {
                    self.out = d.display().to_string();
                }
                // The CLI's journal of a run that stopped.
                if !self.out.trim().is_empty()
                    && Path::new(self.out.trim()).join(".unrepack-resume").is_file()
                {
                    ui.label(
                        RichText::new(
                            "This folder holds an unpacking that stopped. Unpack continues it; use \
                             the same repack and the same choice under \"While unpacking\".",
                        )
                        .small()
                        .color(ui.visuals().warn_fg_color),
                    );
                }
                if let Some(d) = Self::folder_row(ui, "Decoders (optional)", &mut self.decoders) {
                    self.decoders = d.display().to_string();
                }
                ui.label(
                    RichText::new(
                        "Leave Decoders empty: unrepack reads the repack's decoders (cls-*.dll, cls.ini, arc.ini) out of \
                         its setup*.exe without running it. Fill it in only to use a folder of decoders instead.",
                    )
                    .small()
                    .weak(),
                );
            });

            self.refresh_parts();
            if self.installers.len() > 1 && self.decoders.trim().is_empty() {
                egui::ComboBox::from_label("Decoder installer")
                    .selected_text(self.installer.as_deref().unwrap_or("Choose installer"))
                    .show_ui(ui, |ui| {
                        for file in &self.installers {
                            let name = file.file_name().unwrap().to_string_lossy();
                            ui.selectable_value(&mut self.installer, Some(name.to_string()),name.as_ref());
                        }
                    });
            }
            self.parts_card(ui);

            card(ui, "While unpacking", |ui| {
                let warn = ui.visuals().warn_fg_color;
                let per_block = self.mode == Mode::FreePerBlock;
                for (mode, title, note, risky) in [
                    (
                        Mode::Keep,
                        "Keep the repack",
                        "Safe. Needs room for both the repack and the game. A stopped run continues.",
                        false,
                    ),
                    (
                        Mode::DeleteEach,
                        "Delete each data file once it is fully unpacked",
                        "Safe. Frees space as it goes; every file is checked first. A stopped run continues.",
                        false,
                    ),
                    if per_block {
                        (
                            Mode::FreePerBlock,
                            "Free the repack while reading it",
                            "Safe. A stopped run continues, but a data file that is one block (most DODI \
                             repacks) is only freed once it is done, like the option above.",
                            false,
                        )
                    } else {
                        (
                            Mode::FreeAsRead,
                            "Free the repack while reading it",
                            "Least space. If the drive runs low on space, a crash or power cut after that \
                             loses the data file being read: you'd download that one again.",
                            true,
                        )
                    },
                ] {
                    ui.radio_value(&mut self.mode, mode, title);
                    ui.add_space(-6.0);
                    ui.indent(mode as u8, |ui| {
                        let note = RichText::new(note).small();
                        ui.label(if risky { note.color(warn) } else { note.weak() });
                        if matches!(mode, Mode::FreeAsRead | Mode::FreePerBlock) {
                            let mut safe = per_block;
                            let label = "Free each block only once its files are saved";
                            if ui.checkbox(&mut safe, label).changed() {
                                self.mode = if safe {
                                    Mode::FreePerBlock
                                } else {
                                    Mode::FreeAsRead
                                };
                            }
                        }
                    });
                }
            });
        });

        ui.horizontal(|ui| {
            let unpack = egui::Button::new(RichText::new("Unpack").strong().color(Color32::WHITE))
                .fill(ui.visuals().selection.bg_fill)
                .min_size(egui::vec2(120.0, 32.0));
            if ui.add_enabled(!running && !installing, unpack).clicked() {
                if self.mode == Mode::Keep {
                    self.start(&ctx, false);
                } else {
                    self.ask = Some(Ask::Extract);
                }
            }
            let side = egui::vec2(0.0, 32.0);
            if ui
                .add_enabled(
                    !running && !installing,
                    egui::Button::new("Check space").min_size(side),
                )
                .clicked()
            {
                self.start(&ctx, true);
            }
            if ui
                .add_enabled(running, egui::Button::new("Stop").min_size(side))
                .clicked()
            {
                self.ask = Some(Ask::Stop);
            }
            if self.unpacked
                && Path::new(&self.out).is_dir()
                && ui.button("📂 Open install folder").clicked()
            {
                let _ = Command::new("explorer").arg(&self.out).spawn();
            }
            let mut shortcut = None;
            if self.unpacked
                && let Some(g) = &self.game
                && g.path.is_file()
            {
                let guess = if g.guess { " (a guess)" } else { "" };
                if ui
                    .button(format!("Show the game's .exe{guess}"))
                    .on_hover_text(g.path.display().to_string())
                    .clicked()
                {
                    // Explorer wants /select,"path" with its own quotes.
                    let _ = Command::new("explorer")
                        .raw_arg(format!("/select,\"{}\"", g.path.display()))
                        .spawn();
                }
                if ui
                    .button(format!("Create desktop shortcut{guess}"))
                    .clicked()
                {
                    shortcut = Some(create_shortcut(None, g));
                }
            }
            if let Some(r) = shortcut {
                let ok = r.is_ok();
                let msg = r.unwrap_or_else(|e| e);
                self.outcome = Some(match self.outcome.take() {
                    Some(Outcome::Ok(m)) if ok => Outcome::Ok(format!("{m}\n{msg}")),
                    Some(Outcome::Ok(m) | Outcome::Failed(m)) => {
                        Outcome::Failed(format!("{m}\n{msg}"))
                    }
                    _ => Outcome::Failed(msg),
                });
            }
        });
        if ui
            .add_enabled(
                !running && Path::new(self.repack.trim()).is_dir(),
                egui::Button::new("🛡 Let Windows Defender skip this repack…").small(),
            )
            .on_hover_text("Defender often removes repack decoders and Setup.exe mid-unpack.")
            .clicked()
        {
            self.ask = Some(Ask::Defender);
        }
        ui.label(
            RichText::new(
                "unrepack runs the decoders that came with the download. Use repacks you trust.",
            )
            .small()
            .weak(),
        );

        if let Some((phase, done, total)) = &self.progress {
            let frac = *done as f32 / (*total).max(1) as f32;
            // The mode can't change during a run, and still shows the last run's after it.
            let step = match (phase.as_str(), self.mode) {
                ("verifying", _) => "Step 1 of 2: checking every file before anything is changed",
                ("checking", _) => "Checking the finished game",
                ("extracting", Mode::DeleteEach | Mode::FreeAsRead | Mode::FreePerBlock) => {
                    "Step 2 of 2: unpacking"
                }
                _ => "Unpacking",
            };
            ui.label(RichText::new(step).strong());
            ui.add(
                egui::ProgressBar::new(frac)
                    .desired_height(22.0)
                    .animate(running)
                    .text(format!(
                        "{:.0}%   {} of {}",
                        frac * 100.0,
                        human(*done),
                        human(*total)
                    )),
            );
        } else if running {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading the repack…");
            });
        }

        let shown = match &self.outcome {
            Some(Outcome::Ok(m)) => Some((OK_GREEN, m)),
            Some(Outcome::Failed(m)) => Some((ui.visuals().error_fg_color, m)),
            Some(Outcome::Stopped(m)) => Some((ui.visuals().warn_fg_color, m)),
            None => None,
        };
        if let Some((color, m)) = shown {
            banner(ui, color, |ui| {
                ui.label(RichText::new(m).color(color).strong());
            });
        }

        ui.add_space(2.0);
        ui.label(RichText::new("Log").strong());
        egui::Frame::group(ui.style())
            .fill(ui.visuals().extreme_bg_color)
            .inner_margin(8)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.log.is_empty() {
                            ui.label(RichText::new("The CLI's output appears here.").weak());
                        }
                        for l in &self.log {
                            ui.label(RichText::new(l).monospace().size(12.0));
                        }
                    });
            });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(ask) = self.ask else { return };
        if matches!(ask, Ask::Stop | Ask::Close) && self.run.is_none() {
            // The run ended while the question was open.
            self.ask = None;
            return;
        }
        let destroys = self.stop_destroys();
        let done = self.run.as_ref().is_some_and(|r| r.done);
        let mut answer = None;
        let defender = format!(
            "Windows Defender often flags a repack's decoders and Setup.exe and removes them while \
             unpacking. This adds Defender exclusions for unrepack's own programs and for this folder:\n\n\
             {}\n\nDefender then won't scan anything in that folder, so do this only for a repack you \
             trust. Windows asks for administrator permission next. To undo it: Windows Security > \
             Virus & threat protection > Manage settings > Exclusions.",
            self.repack.trim()
        );
        egui::Modal::new(egui::Id::unique("ask")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            let (title, text, yes) = match ask {
                Ask::Defender => (
                    "Let Windows Defender skip this repack?",
                    defender.as_str(),
                    "Add exclusion",
                ),
                Ask::Extract if self.mode == Mode::FreeAsRead => (
                    "Free the repack while reading it?",
                    "Each block of the repack is freed once its files are on disk. If the drive runs low on \
                     space, the block being read is freed as it is read. If the run stops after that (a crash, \
                     a power cut, a decoder failure), the data file being read is partly gone: pressing Unpack \
                     again finishes everything else and names that one file to download again. Every file is \
                     checked first, before anything is freed.\n\n\
                     unrepack runs the decoders that came with the download.",
                    "Unpack and free the repack",
                ),
                Ask::Extract if self.mode == Mode::FreePerBlock => (
                    "Free the repack block by block?",
                    "Each block of the repack is freed once its files are on disk. If the run stops, press \
                     Unpack again to continue; nothing is lost. Every file is checked first, before anything \
                     is freed.\n\nunrepack runs the decoders that came with the download.",
                    "Unpack and free the repack",
                ),
                Ask::Extract => (
                    "Delete each data file when done?",
                    "Each data file is deleted once all of it is unpacked and checked. Every file is checked \
                     first, before anything is deleted.\n\nunrepack runs the decoders that came with the download.",
                    "Unpack and delete",
                ),
                Ask::Stop | Ask::Close if done => (
                    "Stop checking the game?",
                    "The game is already unpacked. Only the check of its files stops.",
                    "Stop",
                ),
                Ask::Stop | Ask::Close if destroys => (
                    "Stop now and lose part of the repack?",
                    "Space ran low, so the data file being read is partly freed already. Stopping now means \
                     downloading that data file again; pressing Unpack again continues with everything else.",
                    "Stop anyway",
                ),
                Ask::Stop | Ask::Close if self.mode == Mode::FreeAsRead => (
                    "Stop unpacking?",
                    "Space hasn't run low, so the data file being read is still whole: press Unpack again, with \
                     the same repack, folder and choices, to continue where it stopped. Only one of Setup's own \
                     commands can't be continued: if one is running, let it finish first.",
                    "Stop",
                ),
                Ask::Stop | Ask::Close => (
                    "Stop unpacking?",
                    "Nothing is lost: press Unpack again, with the same repack, folder and choices, to \
                     continue where it stopped.",
                    "Stop",
                ),
            };
            ui.heading(title);
            ui.add_space(4.0);
            ui.label(text);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let danger = destroys || (ask == Ask::Extract && self.mode == Mode::FreeAsRead);
                let mut b = egui::Button::new(yes);
                if danger {
                    b = b.fill(ui.visuals().error_fg_color.gamma_multiply(0.5));
                }
                if ui.add(b).clicked() {
                    answer = Some(true);
                }
                let no = if matches!(ask, Ask::Stop | Ask::Close) { "Keep going" } else { "Cancel" };
                if ui.button(no).clicked() {
                    answer = Some(false);
                }
            });
        });
        match answer {
            Some(true) => {
                self.ask = None;
                match ask {
                    Ask::Extract => self.start(ctx, false),
                    Ask::Defender => {
                        self.outcome = Some(match defender_exclude(Path::new(self.repack.trim())) {
                            Ok(true) => Outcome::Ok(
                                "Windows Defender now skips unrepack and this repack folder."
                                    .into(),
                            ),
                            Ok(false) => Outcome::Stopped(
                                "No exclusion added: the administrator prompt was declined.".into(),
                            ),
                            Err(e) => Outcome::Failed(e),
                        })
                    }
                    Ask::Stop => self.stop(),
                    Ask::Close => {
                        self.stop();
                        self.closing = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
            Some(false) => self.ask = None,
            None => {}
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll();
        self.poll_update(&ctx);
        if self.run.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
            // Closing the window would leave the CLI running unseen, or kill
            // it mid-run: ask instead.
            if ctx.input(|i| i.viewport().close_requested()) && !self.closing {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.ask = Some(Ask::Close);
            }
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(16))
            .show(ui, |ui| self.body(ui));
        self.dialogs(&ctx);
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("unrepack")
            .with_inner_size([820.0, 760.0])
            .with_min_inner_size([560.0, 460.0]),
        ..Default::default()
    };
    eframe::run_native(
        "unrepack",
        options,
        Box::new(|cc| {
            theme(&cc.egui_ctx);
            Ok(Box::new(App::new(&cc.egui_ctx)))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_pick_the_inputs() {
        let mut parts = parse_parts(
            "required\ton\t9\t90\tdata1.doi\r\nlanguage\ton\t1\t10\tEnglish.doi\n\
             language\toff\t1\t11\tFrench.doi\noptional\ton\t2\t20\tArtwork_Mini.doi\nbad line\n",
        );
        assert_eq!(parts.len(), 4);
        assert_eq!(
            parts[2],
            Part {
                kind: "language".into(),
                on: false,
                unpacked: 11,
                name: "French.doi".into()
            }
        );
        let r = Path::new("R");
        assert_eq!(
            inputs("R", &parts),
            ["data1.doi", "English.doi", "Artwork_Mini.doi"]
                .map(|n| r.join(n).display().to_string())
        );
        parts[2].on = true;
        assert_eq!(inputs("R", &parts), ["R"]);
        assert_eq!(inputs("R", &[]), ["R"]);
    }

    #[test]
    fn args_and_progress_lines() {
        let r = ["R".to_string()];
        assert_eq!(
            cli_args(&r, "O", "", Mode::Keep, false),
            ["extract", "R", "-o", "O", "--no-verify", "--yes"]
        );
        assert_eq!(
            cli_args(&["A".into(), "B".into()], "O", "", Mode::Keep, true),
            ["extract", "A", "B", "-o", "O", "--no-verify", "--check"]
        );
        assert_eq!(
            cli_args(&r, "O", "D", Mode::FreeAsRead, true),
            [
                "extract",
                "R",
                "-o",
                "O",
                "--decoders",
                "D",
                "--free-as-read",
                "--check"
            ]
        );
        assert_eq!(
            cli_args(&r, "O", "", Mode::DeleteEach, false)[4],
            "--delete-each"
        );
        assert_eq!(
            cli_args(&r, "O", "", Mode::FreePerBlock, false)[4],
            "--free-per-block"
        );
        assert_eq!(
            parse_progress("@progress verifying 5 10"),
            Some(("verifying".into(), 5, 10))
        );
        assert_eq!(parse_progress("rzw: 42% done"), None);
        assert_eq!(parse_progress("@progress extracting x 10"), None);
    }

    #[test]
    fn stopping_is_a_loss_from_low_space_to_the_next_data_file() {
        let after = |lines: &[&str]| lines.iter().fold(false, |l, x| freeing_after(l, x));
        let low = "space is low: freeing data1.doi as it is read from here on";
        assert!(!after(&["extracting", r"extracting C:\r\data1.doi"]));
        assert!(after(&[r"extracting C:\r\data1.doi", low, "rzw: 42% done"]));
        assert!(after(&[low, "extracting", "extracting textures"]));
        assert!(!after(&[low, r"extracting C:\r\data2.doi"]));
    }

    #[test]
    fn update_plans_and_check_output() {
        assert_eq!(update_plan(false, true), UpdatePlan::Nothing);
        assert_eq!(update_plan(false, false), UpdatePlan::Nothing);
        assert_eq!(update_plan(true, true), UpdatePlan::Install);
        assert_eq!(update_plan(true, false), UpdatePlan::Offer);
        assert_eq!(
            parse_check("update available: 0.3.2\r\n"),
            Some("0.3.2".into())
        );
        assert_eq!(parse_check("up to date: 0.3.1\n"), None);
        assert_eq!(parse_check("update available: \n"), None);
        assert_eq!(parse_check("update available: 1.2.3; calc"), None);
    }

    #[test]
    fn defender_command_quotes_paths() {
        let c = defender_command(
            Path::new(r"C:\u"),
            Path::new(r"D:\Bob's Game [DODI Repack]"),
        );
        assert!(c.starts_with("$ErrorActionPreference='Stop'; Add-MpPreference -ExclusionProcess 'C:\\u\\unrepack-gui.exe','C:\\u\\unrepack.exe','C:\\u\\unrepack-clshost.exe' "), "{c}");
        assert!(
            c.ends_with(r" -ExclusionPath 'D:\Bob''s Game [DODI Repack]'"),
            "{c}"
        );
    }

    #[test]
    fn game_lines_and_shortcut_names() {
        assert_eq!(
            parse_game("game: C:\\G\\a.exe\t-w 1\tC:\\G\tMy Game"),
            Some(GameExe {
                path: r"C:\G\a.exe".into(),
                params: "-w 1".into(),
                dir: r"C:\G".into(),
                name: "My Game".into(),
                guess: false
            })
        );
        let g = parse_game("game (a guess): C:\\G\\a b.exe").unwrap();
        assert!(g.guess && g.params.is_empty() && g.name.is_empty());
        assert_eq!(g.path, Path::new(r"C:\G\a b.exe"));
        assert_eq!(parse_game("game: "), None);
        assert_eq!(parse_game("gamer: x"), None);
        assert_eq!(shortcut_name("A: B/C?*.", "F"), "A BC");
        assert_eq!(shortcut_name(" ?? ", "Folder"), "Folder");
        assert_eq!(shortcut_name("", ""), "Game");
    }

    #[test]
    fn shortcut_is_made_once_and_never_overwrites() {
        let d = std::env::temp_dir().join(format!("unrepack-lnk-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        let game = |exe: &str, params: &str| GameExe {
            path: Path::new(&root).join("System32").join(exe),
            params: params.into(),
            dir: String::new(),
            name: "It's a \u{2019}test\u{2018} $x `y` \"z\"".into(),
            guess: false,
        };
        let msg = create_shortcut(Some(&d), &game("notepad.exe", "a 'b' \u{2019}c")).unwrap();
        assert!(msg.starts_with("Shortcut made: "), "{msg}");
        assert!(
            msg.ends_with("It's a \u{2019}test\u{2018} $x `y` z.lnk"),
            "{msg}"
        );
        let again = create_shortcut(Some(&d), &game("notepad.exe", "a 'b' \u{2019}c")).unwrap();
        assert!(
            again.starts_with("The shortcut is already there"),
            "{again}"
        );
        let other = create_shortcut(Some(&d), &game("calc.exe", "")).unwrap();
        assert!(other.ends_with("z (2).lnk"), "{other}");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
        let read = |f: &str| {
            let o = Command::new(Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
                .args(["-NoProfile", "-NonInteractive", "-Command"])
                .arg("[Console]::OutputEncoding=[Text.Encoding]::UTF8; $s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:F); $s.TargetPath+'|'+$s.Arguments+'|'+$s.WorkingDirectory")
                .env("F", d.join(f))
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .unwrap();
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        let n = "It's a \u{2019}test\u{2018} $x `y` z";
        let t = Path::new(&root).join("System32");
        assert_eq!(
            read(&format!("{n}.lnk")).to_lowercase(),
            format!(
                "{}|a 'b' \u{2019}c|{}",
                t.join("notepad.exe").display(),
                t.display()
            )
            .to_lowercase()
        );
        std::fs::remove_dir_all(&d).unwrap();
    }
}
