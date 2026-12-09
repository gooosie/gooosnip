//! A single global shortcut, persisted as one validated DWORD in HKCU.
use std::fmt;
use windows::{
    core::{w, Error, Result, PCWSTR},
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_HOTKEY_ALREADY_REGISTERED, ERROR_PATH_NOT_FOUND,
            E_INVALIDARG,
        },
        System::Registry::*,
        UI::{
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::{KillTimer, SetTimer},
        },
    },
};

const SETTINGS_KEY: PCWSTR = w!("Software\\gooosnip");
const VALUE_NAME: PCWSTR = w!("CaptureHotkey");
const MODIFIERS: u32 = MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0;
const FIRST_ID: i32 = 1;
const SECOND_ID: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shortcut {
    modifiers: u32,
    key: u32,
}

impl Default for Shortcut {
    fn default() -> Self {
        Self {
            modifiers: MOD_ALT.0,
            key: VK_F1.0 as u32,
        }
    }
}

impl Shortcut {
    pub(crate) fn new(modifiers: u32, key: u32) -> Result<Self> {
        if modifiers & !MODIFIERS != 0
            || modifiers & (MOD_CONTROL.0 | MOD_ALT.0) == 0
            || !(0x08..=0xfe).contains(&key)
            || matches!(key, 0x09 | 0x10..=0x12 | 0x1b | 0x5b..=0x5f | 0xa0..=0xa5 | 0xe5 | 0xe7)
        {
            return Err(Error::new(
                E_INVALIDARG,
                crate::i18n::hotkey_need_modifier(),
            ));
        }
        Ok(Self { modifiers, key })
    }

    fn packed(self) -> u32 {
        (self.modifiers << 16) | self.key
    }

    fn unpack(value: u32) -> Result<Self> {
        Self::new(value >> 16, value & 0xffff)
    }

    pub(crate) fn load() -> Result<Self> {
        Self::read_from(SETTINGS_KEY)
    }

    fn read_from(subkey: PCWSTR) -> Result<Self> {
        let mut value = 0u32;
        let mut size = 4;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey,
                VALUE_NAME,
                RRF_RT_REG_DWORD,
                None,
                Some((&mut value as *mut u32).cast()),
                Some(&mut size),
            )
        };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
            return Ok(Self::default());
        }
        status.ok()?;
        Self::unpack(value)
    }

    pub(crate) fn save(self) -> Result<()> {
        self.save_to(SETTINGS_KEY)
    }

    fn save_to(self, subkey: PCWSTR) -> Result<()> {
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
        struct Key(HKEY);
        impl Drop for Key {
            fn drop(&mut self) {
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
        let key = Key(key);
        unsafe {
            RegSetValueExW(
                key.0,
                VALUE_NAME,
                0,
                REG_DWORD,
                Some(&self.packed().to_le_bytes()),
            )
            .ok()
        }
    }
    pub(crate) fn tokens(self) -> Vec<String> {
        let mut parts = Vec::with_capacity(4);
        for (flag, label) in [
            (MOD_CONTROL.0, "Ctrl"),
            (MOD_ALT.0, "Alt"),
            (MOD_SHIFT.0, "Shift"),
        ] {
            if self.modifiers & flag != 0 {
                parts.push(label.to_string());
            }
        }
        parts.push(self.key_label());
        parts
    }

    fn key_label(self) -> String {
        match self.key {
            0x30..=0x39 | 0x41..=0x5a => char::from_u32(self.key).unwrap().to_string(),
            0x70..=0x87 => format!("F{}", self.key - 0x70 + 1),
            key => {
                let scan = unsafe { MapVirtualKeyW(key, MAPVK_VK_TO_VSC_EX) };
                let extended = if scan & 0xff00 != 0 { 1 << 24 } else { 0 };
                let mut name = [0u16; 64];
                let length =
                    unsafe { GetKeyNameTextW(((scan & 0xff) << 16) as i32 | extended, &mut name) };
                if length > 0 {
                    String::from_utf16_lossy(&name[..length as usize])
                } else {
                    format!("Key {key:X}")
                }
            }
        }
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, token) in self.tokens().iter().enumerate() {
            if index > 0 {
                f.write_str("+")?;
            }
            f.write_str(token)?;
        }
        Ok(())
    }
}

fn register(id: i32, shortcut: Shortcut) -> Result<bool> {
    match unsafe {
        RegisterHotKey(
            None,
            id,
            HOT_KEY_MODIFIERS(shortcut.modifiers) | MOD_NOREPEAT,
            shortcut.key,
        )
    } {
        Ok(()) => Ok(true),
        Err(error) if error.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) struct Hotkey {
    shortcut: Shortcut,
    id: i32,
    registered: bool,
    retry_timer: Option<usize>,
    paused: bool,
}

impl Hotkey {
    pub(crate) fn new() -> Result<Self> {
        let shortcut = Shortcut::load().unwrap_or_else(|error| {
            eprintln!("gooosnip: invalid/unreadable shortcut setting: {error}; using Alt+F1");
            Shortcut::default()
        });
        Self::with_shortcut(shortcut)
    }

    fn with_shortcut(shortcut: Shortcut) -> Result<Self> {
        let mut hotkey = Self {
            shortcut,
            id: FIRST_ID,
            registered: false,
            retry_timer: None,
            paused: false,
        };
        hotkey.resume()?;
        Ok(hotkey)
    }

    pub(crate) fn shortcut(&self) -> Shortcut {
        self.shortcut
    }
    pub(crate) fn registered(&self) -> bool {
        self.registered
    }
    pub(crate) fn matches(&self, id: usize) -> bool {
        !self.paused && self.registered && id == self.id as usize
    }
    pub(crate) fn retry_timer(&self) -> Option<usize> {
        self.retry_timer
    }

    fn stop_timer(&mut self) {
        if let Some(timer) = self.retry_timer.take() {
            unsafe {
                let _ = KillTimer(None, timer);
            }
        }
    }

    fn schedule_retry(&mut self) -> Result<()> {
        if self.retry_timer.is_none() {
            let timer = unsafe { SetTimer(None, 0, 2000, None) };
            if timer == 0 {
                return Err(Error::from_win32());
            }
            self.retry_timer = Some(timer);
        }
        Ok(())
    }

    pub(crate) fn retry(&mut self) -> Result<bool> {
        if self.paused || self.registered || !register(self.id, self.shortcut)? {
            return Ok(false);
        }
        self.registered = true;
        self.stop_timer();
        Ok(true)
    }

    pub(crate) fn pause(&mut self) -> Result<()> {
        if self.registered {
            unsafe {
                UnregisterHotKey(None, self.id)?;
            }
            self.registered = false;
        }
        self.paused = true;
        self.stop_timer();
        Ok(())
    }

    pub(crate) fn resume(&mut self) -> Result<()> {
        self.paused = false;
        if !self.registered {
            self.registered = register(self.id, self.shortcut)?;
        }
        if self.registered {
            self.stop_timer();
        } else {
            self.schedule_retry()?;
        }
        Ok(())
    }

    /// Register the candidate before persisting, and keep the old registration
    /// until both operations succeed. The editor pauses capture while recording.
    pub(crate) fn change(
        &mut self,
        shortcut: Shortcut,
        mut persist: impl FnMut(Shortcut) -> Result<()>,
    ) -> Result<()> {
        if self.registered && shortcut == self.shortcut {
            return persist(shortcut);
        }
        let next_id = if self.id == FIRST_ID {
            SECOND_ID
        } else {
            FIRST_ID
        };
        if !register(next_id, shortcut)? {
            return Err(Error::new(
                ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult(),
                crate::i18n::hotkey_occupied(),
            ));
        }
        if let Err(error) = persist(shortcut) {
            unsafe {
                let _ = UnregisterHotKey(None, next_id);
            }
            return Err(Error::new(
                error.code(),
                crate::i18n::hotkey_save_failed(&error),
            ));
        }
        if self.registered {
            unsafe {
                let _ = UnregisterHotKey(None, self.id);
            }
        }
        self.id = next_id;
        self.shortcut = shortcut;
        self.registered = true;
        self.paused = false;
        self.stop_timer();
        Ok(())
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        self.stop_timer();
        if self.registered {
            unsafe {
                let _ = UnregisterHotKey(None, self.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_modifiers_and_keys_and_round_trips_without_norepeat() -> Result<()> {
        for (mods, key, label) in [
            (MOD_ALT.0, 0x70, "Alt+F1"),
            (MOD_CONTROL.0 | MOD_SHIFT.0, 0x41, "Ctrl+Shift+A"),
            (MOD_CONTROL.0 | MOD_ALT.0, 0x87, "Ctrl+Alt+F24"),
        ] {
            let s = Shortcut::new(mods, key)?;
            assert_eq!(s.to_string(), label);
            assert_eq!(Shortcut::unpack(s.packed())?, s);
        }
        for (mods, key) in [
            (0, 0x41),
            (MOD_SHIFT.0, 0x41),
            (MOD_WIN.0, 0x41),
            (MOD_ALT.0, 0x12),
            (MOD_CONTROL.0, 0x1b),
            (MOD_ALT.0, 0xff),
            (MOD_NOREPEAT.0 | MOD_ALT.0, 0x70),
        ] {
            assert!(Shortcut::new(mods, key).is_err());
        }
        Ok(())
    }

    #[test]
    fn isolated_registry_defaults_and_round_trips_one_value() -> Result<()> {
        let name = windows::core::HSTRING::from(format!(
            "Software\\gooosnipHotkeyTest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        struct Cleanup(windows::core::HSTRING);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe {
                    let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &self.0);
                }
            }
        }
        let _cleanup = Cleanup(name.clone());
        let key = PCWSTR(name.as_ptr());
        assert_eq!(Shortcut::read_from(key)?, Shortcut::default());
        let custom = Shortcut::new(MOD_CONTROL.0 | MOD_SHIFT.0, 0x41)?;
        custom.save_to(key)?;
        assert_eq!(Shortcut::read_from(key)?, custom);
        Shortcut::default().save_to(key)?;
        assert_eq!(Shortcut::read_from(key)?, Shortcut::default());
        Ok(())
    }

    #[test]
    #[ignore = "Briefly registers real global shortcuts; run interactively with one test thread."]
    fn registration_conflict_and_failed_save_preserve_old_and_cancel_restores_it() -> Result<()> {
        let old = Shortcut::new(MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0, 0x86)?;
        let next = Shortcut::new(MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0, 0x87)?;
        let mut hotkey = Hotkey::with_shortcut(old)?;
        assert!(hotkey.registered());
        assert!(register(99, next)?);
        struct Blocker;
        impl Drop for Blocker {
            fn drop(&mut self) {
                unsafe {
                    let _ = UnregisterHotKey(None, 99);
                }
            }
        }
        let blocker = Blocker;
        assert!(hotkey
            .change(next, |_| panic!("must not persist an occupied shortcut"))
            .is_err());
        assert_eq!(hotkey.shortcut(), old);
        assert!(hotkey.registered());
        drop(blocker);
        assert!(hotkey
            .change(next, |_| Err(Error::new(
                E_INVALIDARG,
                "simulated write failure"
            )))
            .is_err());
        assert_eq!(hotkey.shortcut(), old);
        assert!(
            register(98, next)?,
            "failed candidate must have been released"
        );
        unsafe {
            UnregisterHotKey(None, 98)?;
        }
        hotkey.pause()?;
        assert!(!hotkey.matches(hotkey.id as usize));
        hotkey.resume()?;
        assert!(hotkey.registered());
        hotkey.change(next, |_| Ok(()))?;
        assert_eq!(hotkey.shortcut(), next);
        assert!(
            register(98, old)?,
            "old shortcut must be released after successful change"
        );
        unsafe {
            UnregisterHotKey(None, 98)?;
        }
        Ok(())
    }
}
