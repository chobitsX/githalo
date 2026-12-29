//! Launch a terminal with a directory, never a command string. All filesystem
//! checks and process creation here must run off the UI thread.
mod options;
use crate::tr;
pub use options::*;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Stdio;
use std::process::{Child, Command};

#[cfg(target_os = "linux")]
const LINUX_TERMINALS: &[&str] = &[
    "xdg-terminal-exec",
    "ptyxis",
    "x-terminal-emulator",
    "gnome-terminal",
    "konsole",
    "alacritty",
    "kitty",
    "ghostty",
    "wezterm",
    "xterm",
];

/// Only suggest known launchers. The file picker covers other locations.
pub fn installed() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    let candidates = [
        "iTerm.app",
        "Ghostty.app",
        "Warp.app",
        "WezTerm.app",
        "Alacritty.app",
        "kitty.app",
    ]
    .into_iter()
    .flat_map(|name| {
        let global = Path::new("/Applications").join(name);
        let local = dirs::home_dir().map(|home| home.join("Applications").join(name));
        std::iter::once(global).chain(local)
    });
    #[cfg(windows)]
    let candidates = [
        ("LOCALAPPDATA", r"Microsoft\WindowsApps\wt.exe"),
        (
            "SystemRoot",
            r"System32\WindowsPowerShell\v1.0\powershell.exe",
        ),
        ("ProgramFiles", r"PowerShell\7\pwsh.exe"),
    ]
    .into_iter()
    .filter_map(|(var, path)| std::env::var_os(var).map(|root| PathBuf::from(root).join(path)));
    #[cfg(target_os = "linux")]
    let candidates = LINUX_TERMINALS
        .iter()
        .map(|name| Path::new("/usr/bin").join(name));
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let candidates = std::iter::empty::<PathBuf>();
    let mut names = std::collections::BTreeSet::new();
    candidates
        .filter(|p| valid_program(p))
        .filter(|p| {
            let key = p.file_name().unwrap_or_default().to_owned();
            names.insert(key)
        })
        .collect()
}

pub fn valid_program(path: &Path) -> bool {
    if !path.is_absolute() || path.to_str().is_none() {
        return false;
    }
    #[cfg(target_os = "macos")]
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        return path.is_dir();
    }
    #[cfg(windows)]
    {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && path.is_file()
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
}

#[cfg(target_os = "macos")]
fn bundle_command(app: &Path, dir: &Path, mode: OpenMode) -> Command {
    let mut cmd = Command::new("/usr/bin/open");
    cmd.arg("-a").arg(app);
    if Launcher::for_program(app) == Launcher::Warp {
        // Warp routes the request. Querying open windows here would race
        // startup, require extra permissions and add another round trip.
        let action = if mode == OpenMode::Tab {
            "new_tab"
        } else {
            "new_window"
        };
        use std::os::unix::ffi::OsStrExt;
        let path = url::form_urlencoded::byte_serialize(dir.as_os_str().as_bytes())
            .collect::<String>()
            .replace('+', "%20");
        cmd.arg(format!("warp://action/{action}?path={path}"));
    } else {
        cmd.arg(dir);
    }
    cmd
}

fn executable_command(program: &Path, dir: &Path, options: &LaunchOptions) -> Command {
    let launcher = Launcher::for_program(program);
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE;
        cmd.current_dir(super::shell_path(dir));
        if !matches!(launcher, Launcher::WindowsTerminal | Launcher::WezTerm) {
            cmd.creation_flags(CREATE_NEW_CONSOLE);
        }
    }
    #[cfg(unix)]
    {
        cmd.current_dir(dir);
        match program.file_name().and_then(|n| n.to_str()) {
            Some("xdg-terminal-exec" | "ghostty") => {
                let mut arg = std::ffi::OsString::from(if program.ends_with("ghostty") {
                    "--working-directory="
                } else {
                    "--dir="
                });
                arg.push(dir);
                cmd.arg(arg);
            }
            Some("ptyxis" | "alacritty") => {
                cmd.arg("--working-directory").arg(dir);
            }
            Some("kitty") => {
                cmd.arg("--directory").arg(dir);
            }
            _ => {}
        }
    }
    options.configure(&mut cmd, launcher, dir);
    cmd
}

fn start(mut cmd: Command) -> std::io::Result<Child> {
    #[cfg(unix)]
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn()
}

pub fn launch(program: &Path, dir: &Path) -> Result<Child, String> {
    launch_with_options(program, dir, &LaunchOptions::defaults(program))
}

pub fn launch_with_options(
    program: &Path,
    dir: &Path,
    options: &LaunchOptions,
) -> Result<Child, String> {
    if !dir.is_absolute() || !super::filesystem_path(dir).is_dir() {
        return Err(tr!(TERMINAL_MISSING_DIRECTORY).to_owned());
    }
    #[cfg(windows)]
    if crate::wsl::is_wsl_path(dir) {
        return start(super::terminal_command(dir)).map_err(|e| e.to_string());
    }
    if !program.as_os_str().is_empty() {
        options
            .validate(Launcher::for_program(program))
            .map_err(str::to_owned)?;
        if !valid_program(program) {
            return Err(tr!(TERMINAL_INVALID).to_owned());
        }
        #[cfg(target_os = "macos")]
        if program.is_dir() {
            return start(bundle_command(program, dir, options.mode)).map_err(|e| e.to_string());
        }
        return start(executable_command(program, dir, options)).map_err(|e| e.to_string());
    }
    #[cfg(target_os = "macos")]
    return start(bundle_command(Path::new("Terminal"), dir, OpenMode::Native))
        .map_err(|e| e.to_string());
    #[cfg(windows)]
    return start(super::terminal_command(dir)).map_err(|e| e.to_string());
    #[cfg(target_os = "linux")]
    for name in LINUX_TERMINALS {
        if let Ok(child) = start(executable_command(Path::new(name), dir, options)) {
            return Ok(child);
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    Err(tr!(WORKTREE_NO_SUPPORTED_TERMINAL_EMULATOR_FOUND).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_missing_programs_and_directories_without_launching() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(launch(Path::new("relative"), tmp.path()).is_err());
        assert!(launch(&tmp.path().join("missing"), tmp.path()).is_err());
        assert!(launch(Path::new(""), &tmp.path().join("missing")).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn warp_receives_a_single_encoded_directory() {
        let warp = Path::new("/Applications/Warp.app");
        assert_eq!(LaunchOptions::defaults(warp).mode, OpenMode::Tab);
        let path = Path::new("/tmp/订单 4 & B+?%#");
        for (mode, action) in [
            (OpenMode::Tab, "/new_tab"),
            (OpenMode::Window, "/new_window"),
        ] {
            let command = bundle_command(warp, path, mode);
            assert_eq!(command.get_args().len(), 3);
            let arg = command.get_args().last().unwrap().to_str().unwrap();
            let uri = url::Url::parse(arg).unwrap();
            assert_eq!(uri.path(), action);
            assert_eq!(uri.query_pairs().count(), 1);
            assert_eq!(uri.query_pairs().next().unwrap().1, path.to_str().unwrap());
            assert!(uri.fragment().is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn custom_argv_keeps_spaces_and_directory_boundaries() {
        let dir = Path::new("/tmp/订单 & '50% $HOME; [test]");
        let program = Path::new("/usr/local/bin/team-terminal");
        let mut opts = LaunchOptions::defaults(program);
        opts.arguments = vec![
            Argument::Literal("--profile".into()),
            Argument::Literal("My profile".into()),
            Argument::Directory,
        ];
        let cmd = executable_command(program, dir, &opts);
        assert_eq!(cmd.get_current_dir(), Some(dir));
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["--profile", "My profile", dir.to_str().unwrap()]
        );
        assert!(cmd.get_envs().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn terminal_directory_is_passed_literally() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("订单 & '50% $HOME; [test]");
        std::fs::create_dir(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let out = executable_command(
            Path::new("/bin/pwd"),
            &dir,
            &LaunchOptions::defaults(Path::new("/bin/pwd")),
        )
        .output()
        .unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim_end(),
            dir.to_str().unwrap()
        );
        let cmd = executable_command(
            Path::new("/usr/bin/kitty"),
            &dir,
            &LaunchOptions::defaults(Path::new("/usr/bin/kitty")),
        );
        assert_eq!(cmd.get_args().last(), Some(dir.as_os_str()));
        #[cfg(target_os = "macos")]
        assert_eq!(
            bundle_command(
                Path::new("/Applications/Selected App.app"),
                &dir,
                OpenMode::Native
            )
            .get_args()
            .last(),
            Some(dir.as_os_str())
        );
    }
}
