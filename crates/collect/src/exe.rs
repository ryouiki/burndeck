//! Finding a provider CLI so that it can be started without a shell.
//!
//! Order: the account's explicit `exe` (through `expand_path`) → `PATH`
//! (native `.exe`; an npm-style `.cmd` shim is followed to the real
//! executable where the probe notes give the layout) → the install
//! locations seen during the probes. A `.cmd` / `.ps1` shim itself is never
//! returned: it cannot be started without a shell.

use std::path::{Path, PathBuf};

use burndeck_core::model::Provider;

use crate::Ctx;

/// Where each provider's CLI lives.
#[derive(Debug, Clone, Copy)]
pub struct ExeSpec {
    /// File stem of the executable, e.g. `"codex"`.
    pub name: &'static str,
    /// Paths of the real executable relative to the directory of an npm
    /// `.cmd` shim found on `PATH`.
    pub shim_targets: &'static [&'static str],
    /// Known install locations (`~` and `%NAME%` are expanded).
    pub known: &'static [&'static str],
}

/// `probes/codex/NOTES.md`: a native standalone install on `PATH`; the npm
/// layouts are listed there as candidates that were not verified.
pub const CODEX: ExeSpec = ExeSpec {
    name: "codex",
    shim_targets: &[
        r"node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\codex\codex.exe",
        r"node_modules\@openai\codex\vendor\x86_64-pc-windows-msvc\codex\codex.exe",
    ],
    known: &[
        r"%LOCALAPPDATA%\Programs\OpenAI\Codex\bin\codex.exe",
        r"~\.codex\packages\standalone\current\bin\codex.exe",
        r"%APPDATA%\npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\codex\codex.exe",
        r"%APPDATA%\npm\node_modules\@openai\codex\vendor\x86_64-pc-windows-msvc\codex\codex.exe",
    ],
};

/// `probes/claude-official/NOTES.md`: the native installer puts
/// `claude.exe` in `~\.local\bin`. The npm package is a script, not an
/// executable, so there is no shim target.
pub const CLAUDE: ExeSpec = ExeSpec {
    name: "claude",
    shim_targets: &[],
    known: &[r"~\.local\bin\claude.exe"],
};

/// `probes/grok/NOTES.md`: the managed install under the Grok home.
pub const GROK: ExeSpec = ExeSpec {
    name: "grok",
    shim_targets: &[],
    known: &[r"%GROK_HOME%\bin\grok.exe", r"~\.grok\bin\grok.exe"],
};

/// `probes/antigravity/NOTES.md`: the Antigravity CLI.
pub const AGY: ExeSpec = ExeSpec {
    name: "agy",
    shim_targets: &[],
    known: &[r"%LOCALAPPDATA%\agy\bin\agy.exe", r"~\.local\bin\agy.exe"],
};

/// The CLI of a provider.
pub fn spec(provider: Provider) -> &'static ExeSpec {
    match provider {
        Provider::Claude => &CLAUDE,
        Provider::Codex => &CODEX,
        Provider::Gemini => &AGY,
        Provider::Grok => &GROK,
    }
}

/// How an executable was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExeVia {
    /// The account's `exe` setting.
    Config,
    /// A native executable in a `PATH` directory.
    Path,
    /// Behind an npm shim in a `PATH` directory.
    Shim,
    /// One of the known install locations.
    Known,
}

impl ExeVia {
    pub fn as_str(self) -> &'static str {
        match self {
            ExeVia::Config => "config",
            ExeVia::Path => "path",
            ExeVia::Shim => "shim",
            ExeVia::Known => "known",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundExe {
    pub path: PathBuf,
    pub via: ExeVia,
}

/// Find the CLI of `provider`. `explicit` is `AccountConfig::exe`.
pub fn find(provider: Provider, explicit: Option<&str>, ctx: &Ctx) -> Option<FoundExe> {
    resolve(spec(provider), explicit, ctx)
}

/// Find an executable described by `spec`.
///
/// An explicit path that does not lead to an executable gives `None`: the
/// user named a file, so falling back to another install would hide the
/// mistake.
pub fn resolve(spec: &ExeSpec, explicit: Option<&str>, ctx: &Ctx) -> Option<FoundExe> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let path = ctx.expand_path(raw);
        if is_script(&path) {
            let dir = path.parent()?;
            return shim_target(spec, dir).map(|path| FoundExe {
                path,
                via: ExeVia::Config,
            });
        }
        return path.is_file().then_some(FoundExe {
            path,
            via: ExeVia::Config,
        });
    }

    let exe_name = format!("{}.exe", spec.name);
    for dir in path_dirs(ctx) {
        let native = dir.join(&exe_name);
        if native.is_file() {
            return Some(FoundExe {
                path: native,
                via: ExeVia::Path,
            });
        }
        if dir.join(format!("{}.cmd", spec.name)).is_file() {
            if let Some(path) = shim_target(spec, &dir) {
                return Some(FoundExe {
                    path,
                    via: ExeVia::Shim,
                });
            }
        }
    }

    spec.known
        .iter()
        .map(|raw| ctx.expand_path(raw))
        .find(|p| !p.to_string_lossy().contains('%') && p.is_file())
        .map(|path| FoundExe {
            path,
            via: ExeVia::Known,
        })
}

fn shim_target(spec: &ExeSpec, shim_dir: &Path) -> Option<PathBuf> {
    spec.shim_targets
        .iter()
        .map(|rel| shim_dir.join(rel))
        .find(|p| p.is_file())
}

fn is_script(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["cmd", "bat", "ps1"]
            .iter()
            .any(|s| e.eq_ignore_ascii_case(s))
    })
}

/// The directories of `PATH`, in order, without empty or relative entries.
fn path_dirs(ctx: &Ctx) -> Vec<PathBuf> {
    let Some(path) = ctx.env("PATH").or_else(|| ctx.env("Path")) else {
        return Vec::new();
    };
    path.split(';')
        .map(|s| s.trim().trim_matches('"'))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const TEST: ExeSpec = ExeSpec {
        name: "fakecli",
        shim_targets: &[r"node_modules\fakecli\vendor\fakecli.exe"],
        known: &[r"~\.fakecli\bin\fakecli.exe", r"%FAKE_UNSET%\fakecli.exe"],
    };

    struct Sandbox {
        root: PathBuf,
    }

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("bd-exe-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Sandbox { root }
        }
        fn touch(&self, rel: &str) -> PathBuf {
            let p = self.root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, b"").unwrap();
            p
        }
        fn ctx(&self, path_dirs: &[&str]) -> Ctx {
            let path = path_dirs
                .iter()
                .map(|d| self.root.join(d).to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(";");
            Ctx::new(
                0,
                self.root.join("data"),
                self.root.join("home"),
                move |k| (k == "PATH").then(|| path.clone()),
            )
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn path_wins_over_known_locations() {
        let sb = Sandbox::new("path");
        let on_path = sb.touch(r"bin\fakecli.exe");
        sb.touch(r"home\.fakecli\bin\fakecli.exe");
        let found = resolve(&TEST, None, &sb.ctx(&["empty", "bin"])).unwrap();
        assert_eq!(found.path, on_path);
        assert_eq!(found.via, ExeVia::Path);
    }

    #[test]
    fn npm_shim_is_followed_to_the_real_executable() {
        let sb = Sandbox::new("shim");
        sb.touch(r"npm\fakecli.cmd");
        let real = sb.touch(r"npm\node_modules\fakecli\vendor\fakecli.exe");
        let found = resolve(&TEST, None, &sb.ctx(&["npm"])).unwrap();
        assert_eq!(found.path, real);
        assert_eq!(found.via, ExeVia::Shim);
    }

    #[test]
    fn a_shim_without_a_known_target_is_skipped() {
        let sb = Sandbox::new("bare-shim");
        sb.touch(r"npm\fakecli.cmd");
        assert_eq!(resolve(&TEST, None, &sb.ctx(&["npm"])), None);
        let known = sb.touch(r"home\.fakecli\bin\fakecli.exe");
        let found = resolve(&TEST, None, &sb.ctx(&["npm"])).unwrap();
        assert_eq!(found.path, known);
        assert_eq!(found.via, ExeVia::Known);
    }

    #[test]
    fn explicit_path_is_final() {
        let sb = Sandbox::new("explicit");
        sb.touch(r"bin\fakecli.exe");
        let custom = sb.touch(r"home\tools\my-cli.exe");
        let ctx = sb.ctx(&["bin"]);

        let found = resolve(&TEST, Some(r"~\tools\my-cli.exe"), &ctx).unwrap();
        assert_eq!(found.path, custom);
        assert_eq!(found.via, ExeVia::Config);

        assert_eq!(
            resolve(&TEST, Some(r"~\tools\missing.exe"), &ctx),
            None,
            "a wrong explicit path must not fall back to PATH"
        );
        // Blank means "not set".
        assert_eq!(resolve(&TEST, Some("  "), &ctx).unwrap().via, ExeVia::Path);
    }

    #[test]
    fn explicit_shim_is_followed_but_never_returned() {
        let sb = Sandbox::new("explicit-shim");
        let shim = sb.touch(r"npm\fakecli.cmd");
        let ctx = sb.ctx(&[]);
        assert_eq!(resolve(&TEST, Some(&shim.to_string_lossy()), &ctx), None);
        let real = sb.touch(r"npm\node_modules\fakecli\vendor\fakecli.exe");
        let found = resolve(&TEST, Some(&shim.to_string_lossy()), &ctx).unwrap();
        assert_eq!(found.path, real);
    }

    #[test]
    fn nothing_found_gives_none() {
        let sb = Sandbox::new("none");
        assert_eq!(resolve(&TEST, None, &sb.ctx(&["bin"])), None);
    }

    #[test]
    fn every_provider_has_a_spec() {
        for p in Provider::ALL {
            let s = spec(p);
            assert!(!s.name.is_empty());
            assert!(!s.known.is_empty());
        }
    }
}
