pub const SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "windows"));
pub use platform::set_enabled;

pub fn enabled() -> anyhow::Result<bool> {
    Ok(platform::setting()?.unwrap_or(false))
}

#[cfg(target_os = "linux")]
mod platform {
    use std::{
        env, fs,
        io::{ErrorKind, Write},
        path::{Path, PathBuf},
    };

    use anyhow::{Context, Result, ensure};
    use tempfile::NamedTempFile;

    const MARKER: &str = "X-NoiseTrim-Autostart=true";

    pub fn setting() -> Result<Option<bool>> {
        entry_state(&entry_path()?)
    }

    pub fn set_enabled(enabled: bool) -> Result<()> {
        let entry = entry_path()?;
        let running = enabled.then(env::current_exe).transpose()?;
        write_entry(&entry, running.as_deref())
    }

    fn entry_path() -> Result<PathBuf> {
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| env::home_dir().map(|path| path.join(".config")))
            .context("Could not locate the desktop settings directory")?;
        Ok(config.join("autostart/noisetrim.desktop"))
    }

    fn entry_state(entry: &Path) -> Result<Option<bool>> {
        match fs::read_to_string(entry) {
            Ok(contents) => {
                ensure!(
                    contents.lines().any(|line| line == MARKER),
                    "The startup entry is managed outside NoiseTrim"
                );
                let disabled = contents
                    .lines()
                    .any(|line| matches!(line, "Hidden=true" | "X-GNOME-Autostart-enabled=false"));
                Ok(Some(!disabled))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context("Read the desktop startup entry"),
        }
    }

    fn write_entry(entry: &Path, executable: Option<&Path>) -> Result<()> {
        let present = entry_state(entry)?.is_some();
        if let Some(executable) = executable {
            let command = desktop_command(executable)?;
            let dir = entry
                .parent()
                .context("Find the desktop startup directory")?;
            fs::create_dir_all(dir).context("Create the desktop startup directory")?;
            let mut file = NamedTempFile::new_in(dir)?;
            writeln!(
                file,
                "[Desktop Entry]\nType=Application\nName=NoiseTrim\nExec={command}\nTerminal=false\n{MARKER}"
            )?;
            file.persist(entry)
                .context("Save the desktop startup entry")?;
        } else if present {
            match fs::remove_file(entry) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("Remove the desktop startup entry"),
            }
        }
        Ok(())
    }

    fn desktop_command(executable: &Path) -> Result<String> {
        let path = executable
            .to_str()
            .context("The executable path must be valid UTF-8")?;
        // Some launchers check the first token before expanding percent escapes.
        let mut command = if path.contains('%') {
            String::from("env -- \"")
        } else {
            String::from("\"")
        };
        // Exec applies desktop string escaping before it interprets argument quoting.
        for character in path.chars() {
            match character {
                '\\' => command.push_str(r"\\\\"),
                '"' | '`' | '$' => {
                    command.push_str(r"\\");
                    command.push(character);
                }
                '%' => command.push_str("%%"),
                '\n' => command.push_str(r"\n"),
                '\r' => command.push_str(r"\r"),
                '\t' => command.push_str(r"\t"),
                _ => command.push(character),
            }
        }
        command.push('"');
        Ok(command)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn enables_and_removes_only_its_own_entry() {
            let temp = tempfile::tempdir().unwrap();
            let entry = temp.path().join("autostart/noisetrim.desktop");
            let executable = Path::new("/opt/Noise Trim/bin/noisetrim");
            assert_eq!(entry_state(&entry).unwrap(), None);
            write_entry(&entry, Some(executable)).unwrap();
            let contents = fs::read_to_string(&entry).unwrap();
            assert!(contents.contains("Exec=\"/opt/Noise Trim/bin/noisetrim\"\n"));
            assert_eq!(entry_state(&entry).unwrap(), Some(true));
            fs::write(&entry, format!("{contents}Hidden=true\n")).unwrap();
            assert_eq!(entry_state(&entry).unwrap(), Some(false));
            write_entry(&entry, None).unwrap();
            assert!(!entry.exists());

            fs::write(&entry, "[Desktop Entry]\nName=Other\n").unwrap();
            assert!(write_entry(&entry, Some(executable)).is_err());
            assert!(write_entry(&entry, None).is_err());
            assert!(fs::read_to_string(&entry).unwrap().contains("Name=Other"));
        }

        #[test]
        fn quotes_spaces_dollar_signs_and_desktop_field_codes() {
            let path = Path::new("/opt/Noise Trim 100%/mic$1");
            assert_eq!(
                desktop_command(path).unwrap(),
                r#"env -- "/opt/Noise Trim 100%%/mic\\$1""#
            );
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::{env, io::ErrorKind};

    use anyhow::{Context, Result, ensure};
    use winreg::{
        RegKey,
        enums::{HKEY_CURRENT_USER, KEY_SET_VALUE},
    };

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE: &str = "NoiseTrim";

    pub fn setting() -> Result<Option<bool>> {
        let value: std::io::Result<String> = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(RUN)
            .and_then(|run| run.get_value(VALUE));
        match value {
            Ok(command) => Ok(Some(!command.is_empty())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context("Read the Windows startup setting"),
        }
    }

    pub fn set_enabled(enabled: bool) -> Result<()> {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        if enabled {
            let path = env::current_exe()?;
            let path = path
                .to_str()
                .context("The executable path must be valid Unicode")?;
            let command = format!("\"{path}\"");
            ensure!(
                command.encode_utf16().count() <= 260,
                "Windows startup requires a command of at most 260 characters"
            );
            let (run, _) = user.create_subkey(RUN)?;
            run.set_value(VALUE, &command)
                .context("Save the Windows startup setting")?;
        } else {
            let removed = user
                .open_subkey_with_flags(RUN, KEY_SET_VALUE)
                .and_then(|run| run.delete_value(VALUE));
            if let Err(error) = removed
                && error.kind() != ErrorKind::NotFound
            {
                return Err(error).context("Remove the Windows startup setting");
            }
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
mod platform {
    use anyhow::{Result, bail};

    pub fn setting() -> Result<Option<bool>> {
        Ok(None)
    }

    pub fn set_enabled(_: bool) -> Result<()> {
        bail!("Start with the system is available on Linux and Windows")
    }
}
