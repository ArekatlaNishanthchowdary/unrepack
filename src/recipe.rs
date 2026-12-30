//! What an ISDone-based installer does, read from its [Code] script: which
//! data files it unpacks where, the decoder settings it changes, and the
//! commands it runs after unpacking (FitGirl rebuilds game archives that
//! way). Paths keep Inno's `{tmp}`, `{app}`, `{src}` and `{cmd}` until
//! [`Places::expand`] fills them in.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use crate::freearc::safe_path;
use crate::ifps::{Call, Val};

#[derive(Debug, PartialEq)]
pub enum Step {
    /// SetIniString on a file in `{tmp}`.
    Ini {
        file: String,
        section: String,
        key: String,
        value: String,
    },
    /// ISArcExtract of `{src}\<data>`. `tools` unpacks into `{tmp}` (the
    /// installer's own helpers), else into `dest` under `{app}`. `sub`: only
    /// what is under that folder in the archive, with the folder taken off.
    /// `component`: the wizard choice it belongs to (`local\eng`), if any.
    Extract {
        data: String,
        tools: bool,
        dest: PathBuf,
        sub: String,
        component: Option<String>,
    },
    /// ISExec: a program, its parameters and the folder it runs in.
    /// `makes`: what Setup shows while it runs, which for FitGirl's rebuild
    /// steps is the game file they make (`archive\pc\...\x.archive`).
    Run {
        exe: String,
        params: String,
        dir: String,
        makes: String,
    },
    DelTree(String),
    DeleteFile(String),
}

/// Calls that change something and that a recipe can't stand in for.
const UNSUPPORTED: &[&str] = &[
    "ISPrecompExtract",
    "ISSrepExtract",
    "ISxDeltaExtract",
    "IS7zipExtract",
    "ISRarExtract",
    "ISPackZIP",
    "ShellExec",
    "SaveStringToFile",
    "RenameFile",
    "FileCopy",
    "RegWriteStringValue",
    "RegWriteDWordValue",
];

fn text(c: &Call, i: usize) -> Result<&str> {
    match c.args.get(i) {
        Some(Val::Str(s)) => Ok(s),
        _ => bail!(
            "Setup's {} call has an argument unrepack can't work out (number {})",
            c.name,
            i + 1
        ),
    }
}

/// Calls that leave the game files alone, so a recipe can skip them (DODI):
/// copying the uninstaller's skin into `{app}\Uninstall`, running an
/// installer under `{src}\Redist`, and the "shut down when done" box. Also
/// FitGirl's closing `taskkill /f /im xtool.exe`: unrepack doesn't kill
/// programs by name all over the system.
fn cosmetic(c: &Call) -> bool {
    let arg = |i| match c.args.get(i) {
        Some(Val::Str(s)) => s.to_ascii_lowercase(),
        _ => String::new(),
    };
    match c.name.to_ascii_uppercase().as_str() {
        "FILECOPY" => {
            let to = arg(1);
            to.strip_prefix(r"{app}\uninstall\")
                .is_some_and(|n| !n.is_empty() && !n.contains(['\\', '/', ':']))
        }
        "EXEC" => {
            let exe = arg(0);
            exe.strip_prefix(r"{src}\redist\")
                .is_some_and(|n| !n.contains(['/', ':']) && !n.split('\\').any(|p| p == ".."))
                || (exe == "{cmd}" && arg(1).starts_with("shutdown "))
        }
        "ISEXEC" => arg(3) == "taskkill.exe",
        _ => false,
    }
}

/// A file straight inside `{src}` or `{tmp}`: its name.
fn plain(path: &str, place: &str) -> Option<String> {
    let rest = path.strip_prefix(place)?.strip_prefix('\\')?;
    (!rest.is_empty() && !rest.contains(['\\', '/', ':']) && rest != "..").then(|| rest.to_string())
}

/// The steps in script order, or why the script can't be followed.
pub fn steps(calls: &[Call]) -> Result<Vec<Step>> {
    let mut out = Vec::new();
    // ISDone numbers components from 1 in the order the script asks
    // IsComponentSelected about them.
    let mut comps: Vec<String> = Vec::new();
    // Scripts Setup starts without waiting, held for after the next unpack.
    let mut waiting = Vec::new();
    for c in calls {
        let name = c.name.as_str();
        // FitGirl's "limit RAM" choices, off unless ticked.
        if c.optional {
            continue;
        }
        if name.eq_ignore_ascii_case("ISCOMPONENTSELECTED")
            && let Ok(s) = text(c, 0)
            && !comps.iter().any(|x| x.eq_ignore_ascii_case(s))
        {
            comps.push(s.to_string());
        }
        if cosmetic(c) {
            continue;
        }
        if UNSUPPORTED.iter().any(|u| u.eq_ignore_ascii_case(name)) {
            bail!("Setup calls {name}, which unrepack can't do yet");
        }
        match name.to_ascii_uppercase().as_str() {
            "ISARCEXTRACT" => {
                // (component, progress, file, to, sub-folder, delete, unarc.dll, arc.ini, work, pcf)
                let src = text(c, 2)?;
                let data = plain(src, "{src}")
                    .with_context(|| format!("Setup unpacks {src}, which isn't next to it"))?;
                let to = text(c, 3)?.trim_end_matches('\\');
                let tools = to == "{tmp}";
                let dest = if tools || to == "{app}" {
                    PathBuf::new()
                } else if let Some(("{app}" | "(app)", folder)) = to.split_once('\\')
                    && !folder.starts_with('\\')
                    && !folder.contains(['/', '{', '}'])
                {
                    safe_path(b"", folder.as_bytes())
                        .with_context(|| format!("Setup unpacks {data} into {to}"))?
                } else {
                    bail!("Setup unpacks {data} into {to}, which unrepack can't follow");
                };
                let cfg = text(c, 7)?;
                ensure!(
                    plain(cfg, "{tmp}").is_some_and(|n| n.eq_ignore_ascii_case("arc.ini")),
                    "Setup unpacks {data} with {cfg}, not its arc.ini"
                );
                let sub = text(c, 4)?.trim_matches('\\').to_string();
                ensure!(
                    dest.as_os_str().is_empty() || sub.is_empty(),
                    "Setup unpacks only {sub} from {data} into {to}, which unrepack can't follow"
                );
                ensure!(
                    !sub.split('\\').any(|p| p == ".." || p.contains(':')),
                    "Setup unpacks {data} from an odd folder: {sub}"
                );
                let component = match c.args.first() {
                    Some(Val::Int(k)) if *k >= 1 => comps.get(*k as usize - 1).cloned(),
                    _ => None,
                };
                out.push(Step::Extract {
                    data,
                    tools,
                    dest,
                    sub,
                    component,
                });
                if !tools {
                    out.append(&mut waiting);
                }
            }
            "EXEC" => {
                // (file, params, folder, show, wait, result). FitGirl starts a
                // patch script without waiting (wait 0) that loops until the
                // next unpack has written the files it patches. Run once that
                // unpack is done, it does the same, without racing the writer.
                // ponytail: a script that waits for something a later waited
                // command makes would hang; and Setup's overlap of patching
                // with unpacking is lost, which only costs time.
                let exe = text(c, 0)?;
                let script = exe.strip_prefix(r"{tmp}\").is_some_and(|r| {
                    let l = r.to_ascii_lowercase();
                    (l.ends_with(".bat") || l.ends_with(".cmd"))
                        && !r.contains(['/', ':'])
                        && !r.split('\\').any(|p| p.is_empty() || p == "..")
                });
                ensure!(
                    script && matches!(c.args.get(4), Some(Val::Int(0))),
                    "Setup runs {exe} with Exec, which unrepack can't follow"
                );
                waiting.push(Step::Run {
                    exe: exe.to_string(),
                    params: text(c, 1)?.to_string(),
                    dir: text(c, 2)?.to_string(),
                    makes: String::new(),
                });
            }
            "ISEXEC" => {
                // (component, progress, time, file, params, folder, label, show)
                out.push(Step::Run {
                    exe: text(c, 3)?.to_string(),
                    params: text(c, 4)?.to_string(),
                    dir: text(c, 5)?.to_string(),
                    makes: text(c, 6).unwrap_or_default().to_string(),
                });
            }
            "SETINISTRING" => {
                let file = text(c, 3)?;
                out.push(Step::Ini {
                    file: plain(file, "{tmp}").with_context(|| {
                        format!("Setup changes {file}, outside its temp folder")
                    })?,
                    section: text(c, 0)?.to_string(),
                    key: text(c, 1)?.to_string(),
                    value: text(c, 2)?.to_string(),
                });
            }
            "DELTREE" => out.push(Step::DelTree(text(c, 0)?.to_string())),
            "DELETEFILE" => out.push(Step::DeleteFile(text(c, 0)?.to_string())),
            // The uninstaller, run on the failure path only.
            "EXEC2" if text(c, 0)? == "{uninstallexe}" => {}
            "EXEC2" => bail!("Setup runs {}, which unrepack can't follow", text(c, 0)?),
            _ => {}
        }
    }
    out.append(&mut waiting);
    Ok(out)
}

/// The words Setup's commands swap for the repack's folder in its scripts
/// (FitGirl's `fart.exe -w *.bat fitgirl3-path "{src}"`, run in `{tmp}`), so
/// that whether a script reads the repack can be looked up. Refused: any
/// other use of `{src}` by a command, and such a swap before the first
/// unpack into `{app}`, which runs before the scripts can be looked at.
pub fn src_placeholders(steps: &[Step]) -> Result<Vec<String>> {
    let first = steps
        .iter()
        .position(|s| matches!(s, Step::Extract { tools: false, .. }))
        .unwrap_or(steps.len());
    let mut out = Vec::new();
    for (i, s) in steps.iter().enumerate() {
        let Step::Run {
            exe, params, dir, ..
        } = s
        else {
            continue;
        };
        if ![exe, params, dir].iter().any(|x| x.contains("{src}")) {
            continue;
        }
        let word = params
            .trim_end()
            .strip_suffix(r#""{src}""#)
            .filter(|r| r.ends_with(' ') && !r.contains("{src}"))
            .and_then(|r| r.split_whitespace().last())
            .filter(|w| !w.starts_with(['-', '/']) && !w.contains(['"', '{', '}', '*', '?']));
        let in_tmp = dir.is_empty() || (dir.starts_with("{tmp}") && !dir.contains(".."));
        match word {
            Some(w) if i >= first && in_tmp && !exe.contains("{src}") => out.push(w.to_string()),
            _ => bail!("Setup runs {exe} {params} in {dir}, which may read the repack"),
        }
    }
    Ok(out)
}

/// Whether `text` holds `word`, in any case.
pub fn mentions(text: &[u8], word: &str) -> bool {
    let w = word.as_bytes();
    !w.is_empty() && text.windows(w.len()).any(|t| t.eq_ignore_ascii_case(w))
}

/// The game file a rebuild step makes, if its label names one: a relative
/// path, no spaces ("Preparing installation..." isn't one).
pub fn product(makes: &str) -> Option<&str> {
    (makes.contains('\\')
        && !makes.contains([' ', ':'])
        && !makes.starts_with('\\')
        && !makes.split('\\').any(|p| p == ".." || p.is_empty()))
    .then_some(makes)
}

/// Plain number-order extraction misses tools, destinations under `{app}`
/// and commands Setup runs after unpacking.
pub fn needed(steps: &[Step]) -> bool {
    let mut unpacked = false;
    steps.iter().any(|s| match s {
        Step::Extract { tools: true, .. } => true,
        Step::Extract { dest, .. } => {
            unpacked = true;
            !dest.as_os_str().is_empty()
        }
        Step::Run { .. } => unpacked,
        _ => false,
    })
}

/// Where Inno's constants point for this run.
pub struct Places {
    /// Stands in for the installer's `{tmp}`: its decoders and helper tools.
    pub tmp: PathBuf,
    pub app: PathBuf,
    pub src: PathBuf,
}

impl Places {
    /// `s` with the constants filled in. Any other constant is refused.
    pub fn expand(&self, s: &str) -> Result<String> {
        let cmd =
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        let path = |p: &Path| p.display().to_string();
        let out = s
            .replace("{tmp}", &path(&self.tmp))
            .replace("{app}", &path(&self.app))
            .replace("{src}", &path(&self.src))
            .replace("{cmd}", &cmd);
        if let Some(i) = out.find('{')
            && out[i..].find('}').is_some_and(|j| {
                j > 1 && out[i + 1..i + j].bytes().all(|c| c.is_ascii_alphanumeric())
            })
        {
            bail!(
                "Setup uses {}, which unrepack can't fill in",
                &out[i..=i + out[i..].find('}').unwrap()]
            );
        }
        Ok(out)
    }

    /// A path the script deletes, if it is inside `{tmp}` or `{app}`.
    pub fn inside(&self, s: &str) -> Result<PathBuf> {
        let p = PathBuf::from(self.expand(s)?.trim_end_matches('\\'));
        ensure!(
            !p.components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
                && (p.starts_with(&self.tmp) || p.starts_with(&self.app))
                && p != self.app
                && p != self.tmp,
            "Setup deletes {}, outside what unrepack made",
            p.display()
        );
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: &[&str]) -> Call {
        Call {
            name: name.into(),
            args: args.iter().map(|a| Val::Str(a.to_string())).collect(),
            optional: false,
        }
    }

    fn extract(file: &str, to: &str, sub: &str) -> Call {
        let mut c = call(
            "ISArcExtract",
            &[
                "",
                "",
                file,
                to,
                sub,
                "",
                r"{tmp}\unarc.dll",
                r"{tmp}\arc.ini",
                to,
                "",
            ],
        );
        c.args[0] = Val::Int(0);
        c
    }

    #[test]
    fn cyberpunk_shaped_script() {
        let calls = vec![
            call(
                "SETINISTRING",
                &[
                    "External compressor:bz3",
                    "unpackcmd",
                    "bzip3.exe -dc -j 4",
                    r"{tmp}\arc.ini",
                ],
            ),
            extract(r"{src}\fg-07.bin", r"{tmp}\", ""),
            extract(r"{src}\fg-05.bin", r"{app}\", ""),
            call("DIREXISTS", &[r"{app}\temp-fitgirl"]),
            call("DELTREE", &[r"{app}\temp-fitgirl\"]),
            extract(r"{src}\fg-08.bin", r"{tmp}\", "work"),
            call(
                "ISExec",
                &[
                    "",
                    "",
                    "",
                    "{cmd}",
                    r#"/C "{tmp}\xt3\xtool.exe" decode a.xtl a a.archive"#,
                    r"{app}\archive\",
                    "a",
                    "",
                ],
            ),
            call("Exec2", &["{uninstallexe}", "/VERYSILENT", ""]),
        ];
        let mut calls = calls;
        // Ticked only: skipped.
        let mut low_ram = call(
            "SETINISTRING",
            &["Srep", "Memory", "512m", r"{tmp}\CLS.ini"],
        );
        low_ram.optional = true;
        calls.insert(0, low_ram);
        calls.insert(0, call("ISCOMPONENTSELECTED", &[r"local\eng"]));
        let mut eng = extract(r"{src}\fg-selective-english-vo.bin", r"{app}\", "");
        eng.args[0] = Val::Int(1);
        calls.push(eng);
        let s = steps(&calls).unwrap();
        assert_eq!(s.len(), 7);
        assert_eq!(
            s[1],
            Step::Extract {
                data: "fg-07.bin".into(),
                tools: true,
                dest: PathBuf::new(),
                sub: String::new(),
                component: None,
            }
        );
        assert_eq!(
            s[4],
            Step::Extract {
                data: "fg-08.bin".into(),
                tools: true,
                dest: PathBuf::new(),
                sub: "work".into(),
                component: None,
            }
        );
        assert!(matches!(&s[6], Step::Extract { component: Some(c), .. } if c == r"local\eng"));
        assert!(needed(&s));
        assert!(!needed(&s[2..3]));

        let p = Places {
            tmp: r"C:\t".into(),
            app: r"D:\Game".into(),
            src: r"E:\Repack".into(),
        };
        assert_eq!(
            p.expand(r"{tmp}\xt4\xtool.exe").unwrap(),
            r"C:\t\xt4\xtool.exe"
        );
        assert!(p.expand(r"{userdocs}\x").is_err());
        assert_eq!(
            p.inside(r"{app}\temp-fitgirl\").unwrap(),
            PathBuf::from(r"D:\Game\temp-fitgirl")
        );
        assert!(p.inside(r"{app}\").is_err());
        assert!(p.inside(r"{app}\..\x").is_err());
        assert!(p.inside(r"{src}\fg-01.bin").is_err());
    }

    #[test]
    fn unpacking_into_an_app_subfolder_needs_the_script() {
        for (to, expected) in [
            (r"{app}\game\", "game"),
            (r"(app)\game", "game"),
            (r"{app}\Game Files\bin", r"Game Files\bin"),
        ] {
            let s = steps(&[extract(r"{src}\Fg-01.bin", to, "")]).unwrap();
            assert!(needed(&s));
            assert!(
                matches!(&s[0], Step::Extract { tools: false, dest, .. } if dest == Path::new(expected))
            );
        }
    }

    #[test]
    fn refusals() {
        assert!(steps(&[extract(r"{src}\..\x.bin", r"{app}\", "")]).is_err());
        assert!(steps(&[extract(r"{src}\a.bin", r"{app}\game", "only")]).is_err());
        for to in [
            r"{app}\..\x",
            r"{app}\C:\x",
            r"{app}\NUL",
            r"{app}\{tmp}",
            r"{app}\\server\share",
            r"{tmp}\sub",
            r"{src}\game",
        ] {
            assert!(steps(&[extract(r"{src}\a.bin", to, "")]).is_err(), "{to}");
        }
        assert!(steps(&[call("ISPrecompExtract", &[])]).is_err());
        assert!(steps(&[call("Exec2", &[r"{app}\x.exe", "", ""])]).is_err());
        let mut c = call("ISExec", &["", "", "", "{cmd}", "", "", "", ""]);
        c.args[4] = Val::Unknown;
        assert!(steps(&[c]).is_err());
    }

    #[test]
    fn dodi_extras_are_skipped() {
        let calls = [
            call(
                "FILECOPY",
                &[r"{tmp}\dark.png", r"{app}\Uninstall\dark.png"],
            ),
            extract(r"{src}\data1.doi", r"{app}", ""),
            call("EXEC", &[r"{src}\Redist\dxwebsetup.exe", "", ""]),
            call("EXEC", &["{cmd}", "shutdown -s -f -t 00", ""]),
        ];
        let s = steps(&calls).unwrap();
        assert_eq!(s.len(), 1);
        assert!(!needed(&s));
        for bad in [
            call("FILECOPY", &[r"{tmp}\x.dll", r"{app}\x.dll"]),
            call("FILECOPY", &[r"{tmp}\x", r"{app}\Uninstall\..\x.dll"]),
            call("EXEC", &[r"{src}\Redist\..\..\x.exe", "", ""]),
            call("EXEC", &["{cmd}", "/C del x", ""]),
        ] {
            assert!(steps(&[bad]).is_err());
        }
    }

    fn isexec(exe: &str, params: &str, dir: &str) -> Call {
        call("ISExec", &["", "", "", exe, params, dir, "...", ""])
    }

    /// Inno's Exec(file, params, folder, show, wait, result).
    fn exec(exe: &str, wait: Val) -> Call {
        let mut c = call("EXEC", &[exe, "", r"{app}\Game\Paks\"]);
        c.args.extend([Val::Int(0), wait, Val::Unknown]);
        c
    }

    #[test]
    fn a_script_started_without_waiting_runs_after_the_next_unpack() {
        let mut calls = vec![
            call("SETINISTRING", &["s", "k", "v", r"{tmp}\CLS.ini"]),
            isexec(
                "{cmd}",
                r#"/C "{tmp}\fnr.exe" arc.ini fgrplc -1"#,
                r"{tmp}\",
            ),
            isexec(r"{tmp}\FlushFileCache.exe", "", r"{tmp}\"),
            extract(r"{src}\fg-04.bin", r"{app}\", ""),
            call("DELTREE", &[r"{app}\temp-fitgirl\"]),
            extract(r"{src}\fg-05.bin", r"{tmp}\", "work"),
        ];
        for (word, place) in [
            ("fitgirl-path", "{app}"),
            ("fitgirl2-path", "{tmp}"),
            ("fitgirl3-path", "{src}"),
        ] {
            for ext in ["txt", "bat"] {
                let params = format!(r#"-w *.{ext} {word} "{place}""#);
                calls.push(isexec(r"{tmp}\work\fart.exe", &params, r"{tmp}\work\"));
            }
        }
        calls.extend([
            call("DELETEFILE", &[r"{tmp}\work\fart.exe"]),
            exec(r"{tmp}\work\build01.bat", Val::Int(0)),
            extract(r"{src}\fg-01.bin", r"{app}\", ""),
            call("DELTREE", &[r"{app}\temp-fitgirl\"]),
            isexec(r"{tmp}\work\build02.bat", "", r"{app}\Game\Paks\"),
            extract(r"{src}\fg-02.bin", r"{app}\", ""),
            call("DELTREE", &[r"{app}\temp-fitgirl\"]),
            extract(r"{src}\fg-03.bin", r"{app}\", ""),
            call("DELTREE", &[r"{app}\temp-fitgirl\"]),
            isexec(
                "{cmd}",
                r#"/C "{tmp}\x5n.exe" -s-2g -f . new.x5n .&&del new.x5n"#,
                r"{app}\",
            ),
            isexec("taskkill.exe", " /f /im xtool.exe", "{app}"),
            call("Exec2", &["{uninstallexe}", "/VERYSILENT", ""]),
        ]);
        let s = steps(&calls).unwrap();
        let names: Vec<&str> = s
            .iter()
            .map(|s| match s {
                Step::Ini { .. } => "ini",
                Step::Extract { data, .. } => data,
                Step::Run { exe, .. } => exe.rsplit('\\').next().unwrap(),
                Step::DelTree(_) => "deltree",
                Step::DeleteFile(_) => "delete",
            })
            .collect();
        let fart = ["fart.exe"; 6];
        let want = [
            &[
                "ini",
                "{cmd}",
                "FlushFileCache.exe",
                "fg-04.bin",
                "deltree",
                "fg-05.bin",
            ][..],
            &fart,
            &[
                "delete",
                "fg-01.bin",
                "build01.bat",
                "deltree",
                "build02.bat",
                "fg-02.bin",
                "deltree",
                "fg-03.bin",
                "deltree",
                "{cmd}",
            ],
        ]
        .concat();
        assert_eq!(names, want);
        assert_eq!(
            s[14],
            Step::Run {
                exe: r"{tmp}\work\build01.bat".into(),
                params: String::new(),
                dir: r"{app}\Game\Paks\".into(),
                makes: String::new(),
            }
        );
        assert_eq!(src_placeholders(&s).unwrap(), ["fitgirl3-path"; 2]);
        // No unpack into {app} after it: it runs at the end.
        let s = steps(&[exec(r"{tmp}\b.cmd", Val::Int(0))]).unwrap();
        assert!(matches!(&s[..], [Step::Run { exe, .. }] if exe == r"{tmp}\b.cmd"));
        for bad in [
            exec(r"{tmp}\work\b.bat", Val::Int(1)),
            exec(r"{tmp}\work\b.bat", Val::Unknown),
            exec(r"{app}\b.bat", Val::Int(0)),
            exec(r"{tmp}\b.exe", Val::Int(0)),
            exec(r"{tmp}\..\b.bat", Val::Int(0)),
            call("EXEC", &[r"{tmp}\b.bat", "", ""]),
        ] {
            assert!(steps(&[bad]).is_err());
        }
    }

    #[test]
    fn a_command_that_may_read_the_repack_is_told_apart() {
        let app = || Step::Extract {
            data: "a.bin".into(),
            tools: false,
            dest: PathBuf::new(),
            sub: String::new(),
            component: None,
        };
        let run = |exe: &str, params: &str, dir: &str| Step::Run {
            exe: exe.into(),
            params: params.into(),
            dir: dir.into(),
            makes: String::new(),
        };
        let fart = |params: &str, dir: &str| run(r"{tmp}\fart.exe", params, dir);
        let ok = || fart(r#"-w *.bat fitgirl3-path "{src}""#, r"{tmp}\work\");
        assert_eq!(src_placeholders(&[app(), ok()]).unwrap(), ["fitgirl3-path"]);
        assert_eq!(
            src_placeholders(&[fart(r#"x "{app}""#, r"{app}\"), app()]).unwrap(),
            Vec::<String>::new()
        );
        for bad in [
            // Before the first unpack into {app}.
            vec![ok(), app()],
            vec![app(), run(r"{src}\x.exe", "", r"{tmp}\")],
            vec![app(), run("{cmd}", "", r"{src}\")],
            vec![app(), run("{cmd}", r#"/C copy "{src}\x" ."#, r"{tmp}\")],
            vec![app(), fart(r#"-w *.bat "{src}""#, r"{tmp}\")],
            vec![app(), fart(r#"-w *.bat w "{src}""#, r"{app}\")],
            vec![app(), fart(r#"-w *.bat {src} "{src}""#, r"{tmp}\")],
        ] {
            assert!(src_placeholders(&bad).is_err(), "{bad:?}");
        }
        assert!(mentions(b"set p=FitGirl3-Path\r\n", "fitgirl3-path"));
        assert!(!mentions(b"set p=fitgirl2-path", "fitgirl3-path"));
    }

    #[test]
    fn product_takes_only_a_plain_relative_path() {
        assert_eq!(
            product(r"archive\pc\ep1\x.archive"),
            Some(r"archive\pc\ep1\x.archive")
        );
        for bad in [
            "Preparing installation...",
            "...",
            "",
            r"\x\y",
            r"C:\x\y",
            r"a\..\..\y",
            r"a\\y",
        ] {
            assert_eq!(product(bad), None, "{bad}");
        }
    }
}
