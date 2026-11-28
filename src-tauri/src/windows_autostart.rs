use std::io::{self, ErrorKind};
use std::path::Path;

use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_BINARY};
use winreg::{RegKey, RegValue};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const ENABLED: [u8; 12] = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn run_command(executable: &Path) -> io::Result<String> {
    let command = format!("\"{}\"", executable.display());
    if command.encode_utf16().count() > 260 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Willow's startup path is too long",
        ));
    }
    Ok(command)
}

fn startup_approved(value: Option<&RegValue>) -> bool {
    value.is_none_or(|value| {
        value.vtype == REG_BINARY
            && value.bytes.len() >= 12
            && matches!(value.bytes[0], 2 | 6)
    })
}

struct StartupRegistration<'a> {
    user: &'a RegKey,
    name: &'a str,
}

impl StartupRegistration<'_> {
    fn command(&self) -> io::Result<Option<String>> {
        let Some(key) = optional(self.user.open_subkey(RUN))? else {
            return Ok(None);
        };
        optional(key.get_value(self.name))
    }

    fn approval(&self) -> io::Result<bool> {
        let Some(key) = optional(self.user.open_subkey(APPROVED))? else {
            return Ok(true);
        };
        let value = optional(key.get_raw_value(self.name))?;
        Ok(startup_approved(value.as_ref()))
    }

    fn status(&self, executable: &Path) -> io::Result<bool> {
        let expected = run_command(executable)?;
        Ok(self.command()?.is_some_and(|command| command == expected) && self.approval()?)
    }

    #[cfg(any(test, not(debug_assertions)))]
    fn repair(&self, executable: &Path) -> io::Result<()> {
        let Some(command) = self.command()? else {
            return Ok(());
        };
        let expected = run_command(executable)?;
        if command != expected && self.approval()? {
            self.user
                .open_subkey_with_flags(RUN, KEY_SET_VALUE)?
                .set_value(self.name, &expected)?;
        }
        Ok(())
    }

    fn set_enabled(&self, executable: &Path, enabled: bool) -> io::Result<bool> {
        if enabled {
            let command = run_command(executable)?;
            let (run, _) = self.user.create_subkey(RUN)?;
            run.set_value(self.name, &command)?;
            if let Some(approved) = optional(
                self.user
                    .open_subkey_with_flags(APPROVED, KEY_READ | KEY_SET_VALUE),
            )? {
                approved.set_raw_value(
                    self.name,
                    &RegValue {
                        vtype: REG_BINARY,
                        bytes: ENABLED.to_vec(),
                    },
                )?;
            }
        } else if let Some(run) = optional(self.user.open_subkey_with_flags(RUN, KEY_SET_VALUE))? {
            optional(run.delete_value(self.name))?;
        }
        self.status(executable)
    }
}

pub(crate) fn status(name: &str) -> Result<bool, String> {
    with_registration(name, |registration, executable| registration.status(executable))
}

#[cfg(not(debug_assertions))]
pub(crate) fn repair(name: &str) -> Result<(), String> {
    with_registration(name, |registration, executable| registration.repair(executable))
}

pub(crate) fn set_enabled(name: &str, enabled: bool) -> Result<bool, String> {
    with_registration(name, |registration, executable| {
        registration.set_enabled(executable, enabled)
    })
}

fn with_registration<T>(
    name: &str,
    action: impl FnOnce(&StartupRegistration<'_>, &Path) -> io::Result<T>,
) -> Result<T, String> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    action(&StartupRegistration { user: &user, name }, &executable)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RegistryFixture {
        root: RegKey,
        path: String,
    }

    impl RegistryFixture {
        fn new() -> Self {
            let root = RegKey::predef(HKEY_CURRENT_USER);
            let path = format!(
                r"Software\WillowAutostartTest-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap()
            );
            Self { root, path }
        }
    }

    impl Drop for RegistryFixture {
        fn drop(&mut self) {
            let _ = self.root.delete_subkey_all(&self.path);
        }
    }

    #[test]
    fn startup_status_reads_the_windows_enable_flag() {
        for (flag, expected) in [(2, true), (3, false), (6, true), (7, false)] {
            let mut bytes = ENABLED;
            bytes[0] = flag;
            let value = RegValue {
                vtype: REG_BINARY,
                bytes: bytes.to_vec(),
            };
            assert_eq!(startup_approved(Some(&value)), expected);
        }
        assert!(startup_approved(None));
        assert!(!startup_approved(Some(&RegValue {
            vtype: REG_BINARY,
            bytes: vec![2],
        })));
        assert!(run_command(Path::new(&format!(r"C:\{}\Willow.exe", "a".repeat(260)))).is_err());
    }

    #[test]
    fn windows_startup_repairs_legacy_paths_and_preserves_os_opt_out() {
        let fixture = RegistryFixture::new();
        let (root, _) = fixture.root.create_subkey(&fixture.path).unwrap();
        let registration = StartupRegistration {
            user: &root,
            name: "Willow",
        };
        let executable = Path::new(r"C:\Program Files\柳\Willow.exe");
        registration.repair(executable).unwrap();
        assert_eq!(registration.command().unwrap(), None);

        let (run, _) = root.create_subkey(RUN).unwrap();
        run.set_value("Willow", &r"D:\Old Programs\Willow.exe ").unwrap();
        registration.repair(executable).unwrap();
        assert_eq!(
            registration.command().unwrap().as_deref(),
            Some(r#""C:\Program Files\柳\Willow.exe""#)
        );
        assert!(registration.status(executable).unwrap());

        let (approved, _) = root.create_subkey(APPROVED).unwrap();
        let mut disabled = ENABLED;
        disabled[0] = 3;
        disabled[11] = 1;
        approved
            .set_raw_value(
                "Willow",
                &RegValue {
                    vtype: REG_BINARY,
                    bytes: disabled.to_vec(),
                },
            )
            .unwrap();
        assert!(!registration.status(executable).unwrap());
        registration.repair(Path::new(r"C:\Other\Willow.exe")).unwrap();
        assert_eq!(registration.command().unwrap(), Some(run_command(executable).unwrap()));
        assert!(registration.set_enabled(executable, true).unwrap());
        assert!(!registration.set_enabled(executable, false).unwrap());
        assert!(!registration.set_enabled(executable, false).unwrap());
        assert_eq!(registration.command().unwrap(), None);
    }
}
