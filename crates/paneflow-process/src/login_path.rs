#[cfg(unix)]
mod unix;

#[cfg(unix)]
pub use unix::{is_posix_capture_shell, login_path};
#[cfg(windows)]
pub use windows::{login_path, sign_in_environment};

#[cfg(windows)]
mod windows {
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
    use windows_sys::Win32::System::Environment::{
        CreateEnvironmentBlock, DestroyEnvironmentBlock,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    struct Token(HANDLE);

    impl Drop for Token {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    struct Block(*mut c_void);

    impl Drop for Block {
        fn drop(&mut self) {
            unsafe {
                DestroyEnvironmentBlock(self.0);
            }
        }
    }

    fn failed(what: &str) -> String {
        format!("{what}: {}", std::io::Error::last_os_error())
    }

    fn entries(block: &Block) -> Vec<OsString> {
        let mut entries = Vec::new();
        let mut at = block.0.cast::<u16>().cast_const();
        loop {
            let mut length = 0;
            while unsafe { *at.add(length) } != 0 {
                length += 1;
            }
            if length == 0 {
                return entries;
            }
            entries.push(OsString::from_wide(unsafe {
                std::slice::from_raw_parts(at, length)
            }));
            at = unsafe { at.add(length + 1) };
        }
    }

    pub fn sign_in_environment() -> Result<Vec<(OsString, OsString)>, String> {
        let mut token: HANDLE = std::ptr::null_mut();
        let opened = unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_DUPLICATE,
                &mut token,
            )
        };
        if opened == 0 {
            return Err(failed("the user's sign-in token cannot be read"));
        }
        let token = Token(token);
        let mut block = std::ptr::null_mut();
        if unsafe { CreateEnvironmentBlock(&mut block, token.0, 0) } == 0 {
            return Err(failed("the user's environment cannot be read"));
        }
        Ok(entries(&Block(block)).iter().filter_map(pair).collect())
    }

    fn pair(entry: &OsString) -> Option<(OsString, OsString)> {
        let entry: Vec<u16> = entry.encode_wide().collect();
        let equals = entry.iter().position(|unit| *unit == u16::from(b'='))?;
        (equals > 0).then(|| {
            (
                OsString::from_wide(&entry[..equals]),
                OsString::from_wide(&entry[equals + 1..]),
            )
        })
    }

    pub fn login_path() -> Result<String, String> {
        sign_in_environment()?
            .into_iter()
            .find_map(|(name, value)| {
                let value = value.into_string().ok()?;
                (name.eq_ignore_ascii_case("PATH") && !value.is_empty()).then_some(value)
            })
            .ok_or_else(|| "the user's environment has no PATH".to_string())
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_login_path_holds_the_system_folder() {
            let path = super::login_path().expect("a PATH");
            assert!(
                path.split(';')
                    .any(|entry| entry.to_ascii_lowercase().ends_with(r"\system32")),
                "{path}"
            );
        }
    }
}
