//! Built-in launchers own their window/directory switches. Opaque executables
//! get an explicit argv vector, never a command line assembled from a path.
use crate::tr;
use std::path::Path;
use std::process::Command;

pub const MAX_ARGS: usize = 16;
pub const MAX_ARG_CHARS: usize = 256;
pub const MAX_PROFILE_CHARS: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum OpenMode {
    Tab,
    Window,
    Native,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Launcher {
    Warp,
    WindowsTerminal,
    WezTerm,
    Gnome,
    Konsole,
    Native,
    Custom,
}

impl Launcher {
    /// A pure classification. Program and directory validation happen on the
    /// launch worker, never during settings layout.
    pub fn for_program(program: &Path) -> Self {
        if program.as_os_str().is_empty() {
            return Self::Native;
        }
        let Some(name) = program.file_name().and_then(|s| s.to_str()) else {
            return Self::Native;
        };
        #[cfg(target_os = "macos")]
        if program
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            return if name.eq_ignore_ascii_case("Warp.app") {
                Self::Warp
            } else {
                Self::Native
            };
        }
        #[cfg(windows)]
        {
            if name.eq_ignore_ascii_case("wt.exe") {
                return Self::WindowsTerminal;
            }
            if name.eq_ignore_ascii_case("wezterm.exe") {
                return Self::WezTerm;
            }
            if [
                "cmd.exe",
                "powershell.exe",
                "pwsh.exe",
                "wsl.exe",
                "bash.exe",
                "sh.exe",
            ]
            .iter()
            .any(|n| name.eq_ignore_ascii_case(n))
            {
                return Self::Native;
            }
        }
        match name {
            "wezterm" => Self::WezTerm,
            "gnome-terminal" => Self::Gnome,
            "konsole" => Self::Konsole,
            "xdg-terminal-exec"
            | "x-terminal-emulator"
            | "ptyxis"
            | "alacritty"
            | "kitty"
            | "ghostty"
            | "xterm"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "pwsh" => Self::Native,
            _ => Self::Custom,
        }
    }
    pub fn modes(self) -> &'static [OpenMode] {
        use OpenMode::*;
        match self {
            Self::Warp | Self::WezTerm | Self::Konsole => &[Tab, Window],
            Self::WindowsTerminal | Self::Gnome => &[Tab, Window, Native],
            Self::Native | Self::Custom => &[Native],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Argument {
    Literal(String),
    Directory,
}
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct LaunchOptions {
    pub mode: OpenMode,
    pub profile: String,
    pub arguments: Vec<Argument>,
}

impl LaunchOptions {
    pub fn defaults(program: &Path) -> Self {
        Self {
            mode: Launcher::for_program(program).modes()[0],
            profile: String::new(),
            arguments: Vec::new(),
        }
    }
    pub fn validate(&self, launcher: Launcher) -> Result<(), &'static str> {
        if !launcher.modes().contains(&self.mode)
            || (!self.arguments.is_empty() && launcher != Launcher::Custom)
            || (!self.profile.is_empty() && launcher != Launcher::WindowsTerminal)
        {
            return Err(tr!(TERMINAL_OPTIONS_MISMATCH));
        }
        if self.profile.chars().count() > MAX_PROFILE_CHARS
            || self.profile.trim() != self.profile
            || self.profile.chars().any(char::is_control)
            || self.profile.contains([';', '"'])
            || self.profile.starts_with('-')
        {
            return Err(tr!(TERMINAL_PROFILE_INVALID));
        }
        if self.arguments.len() > MAX_ARGS {
            return Err(tr!(TERMINAL_ARGS_LIMIT));
        }
        let mut directory = false;
        for arg in &self.arguments {
            match arg {
                Argument::Literal(v) if v.chars().count() > MAX_ARG_CHARS => {
                    return Err(tr!(TERMINAL_ARGS_LONG));
                }
                Argument::Literal(v) if v.trim().is_empty() || v.chars().any(char::is_control) => {
                    return Err(tr!(TERMINAL_ARGS_INVALID));
                }
                Argument::Directory if directory => return Err(tr!(TERMINAL_ARGS_DUPLICATE)),
                Argument::Directory => directory = true,
                _ => {}
            }
        }
        Ok(())
    }

    pub fn argv<'a>(&'a self, dir: &'a Path) -> impl Iterator<Item = &'a std::ffi::OsStr> {
        self.arguments.iter().map(|a| match a {
            Argument::Literal(value) => std::ffi::OsStr::new(value),
            Argument::Directory => dir.as_os_str(),
        })
    }

    pub(super) fn configure(&self, cmd: &mut Command, launcher: Launcher, dir: &Path) {
        use OpenMode::*;
        match launcher {
            Launcher::WindowsTerminal => {
                match self.mode {
                    Tab => {
                        cmd.args(["-w", "0"]);
                    }
                    Window => {
                        cmd.args(["-w", "-1"]);
                    }
                    Native => {}
                }
                cmd.arg("new-tab");
                if !self.profile.is_empty() {
                    cmd.arg("-p").arg(&self.profile);
                }
                // Do not let wt interpret semicolons in a directory as commands.
                cmd.args(["-d", "."]);
            }
            Launcher::WezTerm => {
                cmd.arg("start");
                if self.mode == Tab {
                    cmd.arg("--new-tab");
                }
                cmd.arg("--cwd").arg(dir);
            }
            Launcher::Gnome => {
                match self.mode {
                    Tab => {
                        cmd.arg("--tab");
                    }
                    Window => {
                        cmd.arg("--window");
                    }
                    Native => {}
                }
                cmd.arg("--working-directory").arg(dir);
            }
            Launcher::Konsole => {
                if self.mode == Tab {
                    cmd.arg("--new-tab");
                }
                cmd.arg("--workdir").arg(dir);
            }
            Launcher::Custom => {
                cmd.args(self.argv(dir));
            }
            Launcher::Native | Launcher::Warp => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(launcher: Launcher, mode: OpenMode, profile: &str) -> Vec<String> {
        let opts = LaunchOptions {
            mode,
            profile: profile.to_string(),
            arguments: vec![],
        };
        opts.validate(launcher).unwrap();
        let mut cmd = Command::new("terminal");
        opts.configure(&mut cmd, launcher, Path::new("/tmp/a & b;账单"));
        cmd.get_args()
            .map(|s| s.to_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn terminal_switches_are_specific_to_each_launcher() {
        use Launcher::{Gnome, Konsole, WezTerm, WindowsTerminal};
        use OpenMode::*;
        assert_eq!(
            args(WindowsTerminal, Tab, "Dev Shell"),
            ["-w", "0", "new-tab", "-p", "Dev Shell", "-d", "."]
        );
        assert_eq!(
            args(WindowsTerminal, Window, ""),
            ["-w", "-1", "new-tab", "-d", "."]
        );
        assert_eq!(args(WindowsTerminal, Native, ""), ["new-tab", "-d", "."]);
        let dir = "/tmp/a & b;账单";
        assert_eq!(args(WezTerm, Tab, ""), ["start", "--new-tab", "--cwd", dir]);
        assert_eq!(args(WezTerm, Window, ""), ["start", "--cwd", dir]);
        assert_eq!(args(Gnome, Tab, ""), ["--tab", "--working-directory", dir]);
        assert_eq!(
            args(Gnome, Window, ""),
            ["--window", "--working-directory", dir]
        );
        assert_eq!(args(Gnome, Native, ""), ["--working-directory", dir]);
        assert_eq!(args(Konsole, Tab, ""), ["--new-tab", "--workdir", dir]);
        assert_eq!(args(Konsole, Window, ""), ["--workdir", dir]);
    }

    #[test]
    fn malformed_or_mismatched_options_do_not_launch() {
        let mut o = LaunchOptions {
            mode: OpenMode::Tab,
            profile: String::new(),
            arguments: vec![],
        };
        for p in ["a;b", "-p", " q", "line\n", "x\"y", &"a".repeat(129)] {
            o.profile = p.to_string();
            assert!(o.validate(Launcher::WindowsTerminal).is_err());
        }
        o.profile.clear();
        assert!(o.validate(Launcher::Custom).is_err());
        o.mode = OpenMode::Native;
        o.arguments = vec![
            Argument::Literal("quoted 'text' with spaces".into()),
            Argument::Directory,
        ];
        assert!(o.validate(Launcher::Custom).is_ok());
        assert!(o.validate(Launcher::WindowsTerminal).is_err());
        assert!(o.validate(Launcher::Native).is_err());
        o.arguments.push(Argument::Directory);
        assert!(o.validate(Launcher::Custom).is_err());
        for invalid in ["", "   ", "a\nb", "a\0b", &"x".repeat(257)] {
            o.arguments = vec![Argument::Literal(invalid.to_string())];
            assert!(o.validate(Launcher::Custom).is_err());
        }
        o.arguments = vec![Argument::Literal("x".into()); MAX_ARGS + 1];
        assert!(o.validate(Launcher::Custom).is_err());
    }
}
