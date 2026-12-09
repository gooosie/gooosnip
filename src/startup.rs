use std::{os::windows::ffi::OsStrExt, path::Path};
use windows::{
    core::{w, Error, Result, PCWSTR},
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, E_FAIL, E_INVALIDARG,
        },
        System::Registry::*,
    },
};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: PCWSTR = w!("gooosnip");

pub(crate) fn is_enabled() -> Result<bool> {
    let executable =
        std::env::current_exe().map_err(|error| Error::new(E_FAIL, error.to_string()))?;
    let expected = command_for(&executable)?;
    Ok(read_command(RUN_KEY)?.is_some_and(|command| commands_match(&command, &expected)))
}

pub(crate) fn set_enabled(enabled: bool) -> Result<()> {
    if enabled {
        let executable =
            std::env::current_exe().map_err(|error| Error::new(E_FAIL, error.to_string()))?;
        write_command(RUN_KEY, &command_for(&executable)?)
    } else {
        delete_command(RUN_KEY)
    }
}

fn command_for(executable: &Path) -> Result<Vec<u16>> {
    let mut command = vec![b'"' as u16];
    command.extend(executable.as_os_str().encode_wide());
    command.push(b'"' as u16);
    // The documented Run command-line limit is 260 characters (without NUL).
    if command.len() > 260 || !executable.is_absolute() {
        return Err(Error::new(
            E_INVALIDARG,
            "Startup requires an absolute executable path of at most 258 characters",
        ));
    }
    command.push(0);
    Ok(command)
}

fn commands_match(left: &[u16], right: &[u16]) -> bool {
    let folded = |value: u16| {
        if (b'A' as u16..=b'Z' as u16).contains(&value) {
            value + 32
        } else {
            value
        }
    };
    left.iter()
        .copied()
        .take_while(|value| *value != 0)
        .map(folded)
        .eq(right
            .iter()
            .copied()
            .take_while(|value| *value != 0)
            .map(folded))
}

fn read_command(subkey: PCWSTR) -> Result<Option<Vec<u16>>> {
    for _ in 0..3 {
        let mut bytes = 0;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey,
                VALUE_NAME,
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut bytes),
            )
        };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
            return Ok(None);
        }
        status.ok()?;
        if bytes > 65536 {
            return Err(Error::new(
                E_INVALIDARG,
                "Startup registry value is too large",
            ));
        }
        // Reserve an extra NUL for REG_SZ values missing their terminator.
        let mut command = vec![0u16; (bytes as usize).div_ceil(2) + 1];
        let mut available = (command.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey,
                VALUE_NAME,
                RRF_RT_REG_SZ,
                None,
                Some(command.as_mut_ptr().cast()),
                Some(&mut available),
            )
        };
        if status == ERROR_MORE_DATA {
            continue;
        }
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
            return Ok(None);
        }
        status.ok()?;
        command.truncate((available as usize / 2).min(command.len()));
        return Ok(Some(command));
    }
    Err(Error::new(
        E_FAIL,
        "Startup registry value changed while reading",
    ))
}

fn write_command(subkey: PCWSTR, command: &[u16]) -> Result<()> {
    let mut key = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey,
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()?;
    }
    let key = Key(key);
    let bytes: Vec<u8> = command
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    unsafe { RegSetValueExW(key.0, VALUE_NAME, 0, REG_SZ, Some(&bytes)).ok() }
}

fn delete_command(subkey: PCWSTR) -> Result<()> {
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, subkey, VALUE_NAME) };
    if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
        Ok(())
    } else {
        status.ok()
    }
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::HSTRING;

    #[test]
    fn startup_quotes_paths_with_spaces_and_unicode() -> Result<()> {
        let command = command_for(Path::new(r"C:\Tools\截图 工具\gooosnip.exe"))?;
        assert_eq!(
            String::from_utf16(&command[..command.len() - 1]).unwrap(),
            r#""C:\Tools\截图 工具\gooosnip.exe""#
        );
        assert_eq!(command.last(), Some(&0));
        assert!(command_for(Path::new(r"relative\snip.exe")).is_err());
        Ok(())
    }

    #[test]
    fn startup_status_compares_the_current_executable_not_just_value_presence() -> Result<()> {
        assert!(commands_match(
            &command_for(Path::new(r"C:\TOOLS\snip.exe"))?,
            &command_for(Path::new(r"c:\tools\SNIP.exe"))?
        ));
        assert!(!commands_match(
            &command_for(Path::new(r"C:\old\snip.exe"))?,
            &command_for(Path::new(r"C:\new\snip.exe"))?
        ));
        Ok(())
    }

    #[test]
    fn registry_round_trip_uses_an_isolated_key_and_leaves_run_untouched() -> Result<()> {
        let name = HSTRING::from(format!(
            "Software\\gooosnipStartupTest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        struct Cleanup(HSTRING);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe {
                    let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &self.0);
                }
            }
        }
        let _cleanup = Cleanup(name.clone());
        let subkey = PCWSTR(name.as_ptr());
        assert!(read_command(subkey)?.is_none());
        let command = command_for(Path::new(r"C:\Tools\截图 工具\gooosnip.exe"))?;
        write_command(subkey, &command)?;
        assert_eq!(read_command(subkey)?.as_deref(), Some(command.as_slice()));
        delete_command(subkey)?;
        assert!(read_command(subkey)?.is_none());
        delete_command(subkey)?;
        Ok(())
    }
}
