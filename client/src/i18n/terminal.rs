//! A small, machine-local table keyed by the exact program chosen by the user.
//! Never load launch options from repository files.
use super::{decode_pref_value, encode_pref_value};
use crate::platform::terminal::{Argument, LaunchOptions, Launcher, MAX_ARGS, OpenMode};
use std::{collections::BTreeMap, path::Path, sync::Arc};

#[derive(Default, Clone, Debug, Eq, PartialEq)]
pub struct TerminalProfiles(Arc<BTreeMap<String, LaunchOptions>>);
impl TerminalProfiles {
    pub fn saved(&self, path: &str) -> Option<&LaunchOptions> {
        self.0.get(path)
    }
    pub fn options(&self, path: &str) -> LaunchOptions {
        self.0
            .get(path)
            .cloned()
            .unwrap_or_else(|| LaunchOptions::defaults(Path::new(path)))
    }

    pub fn set(&mut self, path: &str, options: LaunchOptions) -> Result<(), &'static str> {
        let program = Path::new(path);
        if !program.is_absolute() || path.contains('\0') || path.len() > 4096 {
            return Err(crate::tr!(TERMINAL_INVALID));
        }
        options.validate(Launcher::for_program(program))?;
        if options == LaunchOptions::defaults(program) {
            Arc::make_mut(&mut self.0).remove(path);
        } else {
            if self.0.len() >= 64 && !self.0.contains_key(path) {
                return Err(crate::tr!(TERMINAL_OPTIONS_LIMIT));
            }
            Arc::make_mut(&mut self.0).insert(path.to_owned(), options);
        }
        Ok(())
    }

    pub(super) fn parse_line(&mut self, raw: &str) -> Option<()> {
        if raw.len() > 48 * 1024 {
            return None;
        }
        let mut fields = raw.split('|');
        let path = decode_pref_value(fields.next()?);
        let mode = match fields.next()? {
            "tab" => OpenMode::Tab,
            "window" => OpenMode::Window,
            "native" => OpenMode::Native,
            _ => return None,
        };
        let profile = decode_pref_value(fields.next()?);
        let mut arguments = vec![];
        for field in fields {
            if arguments.len() >= MAX_ARGS {
                return None;
            }
            arguments.push(match field {
                "d" => Argument::Directory,
                other => Argument::Literal(decode_pref_value(other.strip_prefix('v')?)),
            });
        }
        self.set(
            &path,
            LaunchOptions {
                mode,
                profile,
                arguments,
            },
        )
        .ok()
    }

    pub(super) fn append_to(&self, content: &mut String) {
        for (path, options) in self.0.iter() {
            content.push_str("terminal_options=");
            content.push_str(&encode_pref_value(path));
            content.push_str(match options.mode {
                OpenMode::Tab => "|tab|",
                OpenMode::Window => "|window|",
                OpenMode::Native => "|native|",
            });
            content.push_str(&encode_pref_value(&options.profile));
            for arg in &options.arguments {
                match arg {
                    Argument::Directory => content.push_str("|d"),
                    Argument::Literal(s) => {
                        content.push_str("|v");
                        content.push_str(&encode_pref_value(s));
                    }
                }
            }
            content.push('\n');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{AppPreferences, TerminalPreference};

    #[test]
    fn program_options_round_trip_independently_of_the_default_application() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("prefs.ini");
        let path = tmp.path().join("My Terminal 100%.exe");
        let path = path.to_str().unwrap();
        let wz = tmp.path().join("wezterm");
        let wz = wz.to_str().unwrap();
        let mut prefs = AppPreferences::default();
        let mut cli = LaunchOptions::defaults(Path::new(path));
        cli.arguments = vec![
            Argument::Literal("a | b %7C = x".into()),
            Argument::Directory,
            Argument::Literal("d".into()),
        ];
        let mut wez = LaunchOptions::defaults(Path::new(wz));
        assert_eq!(wez.mode, OpenMode::Tab);
        wez.mode = OpenMode::Window;
        prefs.terminal_profiles.set(path, cli.clone()).unwrap();
        prefs.terminal_profiles.set(wz, wez.clone()).unwrap();
        prefs.save(&file).unwrap();
        let loaded = AppPreferences::load(&file);
        assert_eq!(loaded.terminal, TerminalPreference::Ask);
        assert_eq!(loaded.terminal_profiles.options(wz), wez);
        assert_eq!(loaded.terminal_profiles.options(path), cli);
        assert!(loaded.terminal_profiles.options("").arguments.is_empty());
        prefs
            .terminal_profiles
            .set(path, LaunchOptions::defaults(path.as_ref()))
            .unwrap();
        assert!(prefs.terminal_profiles.options(path).arguments.is_empty());
        assert_eq!(loaded.terminal_profiles.options(path), cli);
        assert_eq!(prefs.terminal_profiles.options(wz), wez);
    }
    #[test]
    fn a_bad_record_is_rejected_as_a_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("program.exe");
        let path = file.to_str().unwrap();
        let mut table = TerminalProfiles::default();
        for suffix in [
            "tab||d",
            "native||d|d",
            "native||v--arg|bogus",
            "native||v%0A",
            "native||v",
            "wrong||d",
        ] {
            assert_eq!(
                table.parse_line(&format!("{}|{suffix}", encode_pref_value(path))),
                None
            );
        }
        assert!(table.0.is_empty());
    }
}
