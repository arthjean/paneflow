use std::io::{self, IsTerminal, Write};

use paneflow_host::ssh::{Answer, Asker, CUT, Question, QuestionKind, Secret};

const NOBODY_TO_ASK: &str = "ssh: this connection needs an answer and nobody is at a terminal to give it. Add the key to ssh-agent with ssh-add, trust the host key once with ssh, or run the command in a terminal.";
const LONGEST_ANSWER: usize = 4096;

pub(super) struct AtTheTerminal {
    pub no_prompt: bool,
}

impl Asker for AtTheTerminal {
    fn ask(&self, question: &Question, _: &dyn Fn() -> bool) -> Answer {
        if self.no_prompt {
            let need = match question.kind {
                QuestionKind::Confirm => {
                    "host key confirmation. Verify the host key with ssh and try again."
                }
                QuestionKind::Secret => {
                    "a credential. Load the key into ssh-agent or retry in a terminal."
                }
            };
            return Answer::Unavailable(format!(
                "ssh: SSH prompts are disabled by --no-prompt. This connection needs {need}"
            ));
        }
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Answer::Unavailable(NOBODY_TO_ASK.into());
        }
        let asked = RawTerminal::open().and_then(|mut terminal| match question.kind {
            QuestionKind::Secret => read_answer(&mut terminal, question, false),
            QuestionKind::Confirm => read_answer(&mut terminal, question, true),
        });
        match asked {
            Ok(Some(typed)) if question.kind == QuestionKind::Confirm => confirmed(typed),
            Ok(Some(typed)) => Answer::Given(typed),
            Ok(None) => Answer::Refused,
            Err(error) => {
                Answer::Unavailable(format!("ssh: the terminal cannot take the answer: {error}"))
            }
        }
    }
}

fn confirmed(typed: Secret) -> Answer {
    match typed.expose().trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Answer::Given(Secret::new("yes".into())),
        text if text.starts_with("sha256:") => Answer::Given(typed),
        _ => Answer::Refused,
    }
}

trait Keys {
    fn next_key(&mut self) -> io::Result<Option<char>>;
    fn show(&mut self, text: &str) -> io::Result<()>;
}

fn read_answer(
    keys: &mut impl Keys,
    question: &Question,
    echo: bool,
) -> io::Result<Option<Secret>> {
    let cut = if question.after_a_cut {
        format!("{CUT}\r\n")
    } else {
        String::new()
    };
    keys.show(&format!(
        "SSH connection to {}\r\n{cut}{} ",
        question.destination,
        question.text.replace('\n', "\r\n")
    ))?;
    let typed = typed_line(keys, echo);
    keys.show("\r\n")?;
    typed
}

fn typed_line(keys: &mut impl Keys, echo: bool) -> io::Result<Option<Secret>> {
    let mut typed = zeroize::Zeroizing::new(String::with_capacity(LONGEST_ANSWER));
    loop {
        match keys.next_key()? {
            None | Some('\u{3}' | '\u{4}' | '\u{1b}') => return Ok(None),
            Some('\r' | '\n') => return Ok(Some(Secret::new(typed.as_str().to_owned()))),
            Some('\u{8}' | '\u{7f}') => {
                if typed.pop().is_some() && echo {
                    keys.show("\u{8} \u{8}")?;
                }
            }
            Some('\u{15}') => {
                while typed.pop().is_some() {
                    if echo {
                        keys.show("\u{8} \u{8}")?;
                    }
                }
            }
            Some(key) if key.is_control() || typed.len() + key.len_utf8() > LONGEST_ANSWER => {}
            Some(key) => {
                typed.push(key);
                if echo {
                    keys.show(key.encode_utf8(&mut [0; 4]))?;
                }
            }
        }
    }
}

#[cfg(unix)]
struct RawTerminal {
    terminal: std::fs::File,
    before: libc::termios,
}

#[cfg(unix)]
impl RawTerminal {
    fn open() -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        let terminal = std::fs::File::options()
            .read(true)
            .write(true)
            .open("/dev/tty")?;
        let mut before = std::mem::MaybeUninit::<libc::termios>::uninit();
        if unsafe { libc::tcgetattr(terminal.as_raw_fd(), before.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let before = unsafe { before.assume_init() };
        let mut raw = before;
        raw.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::ICANON | libc::ISIG | libc::IEXTEN);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(terminal.as_raw_fd(), libc::TCSAFLUSH, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { terminal, before })
    }

    fn next_byte(&mut self) -> io::Result<Option<u8>> {
        use std::io::Read;
        let mut byte = [0];
        loop {
            match self.terminal.read(&mut byte) {
                Ok(0) => return Ok(None),
                Ok(_) => return Ok(Some(byte[0])),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(unix)]
impl Keys for RawTerminal {
    fn next_key(&mut self) -> io::Result<Option<char>> {
        let mut bytes = zeroize::Zeroizing::new([0; 4]);
        for length in 1..=bytes.len() {
            let Some(byte) = self.next_byte()? else {
                return Ok(None);
            };
            bytes[length - 1] = byte;
            match std::str::from_utf8(&bytes[..length]) {
                Ok(text) => return Ok(text.chars().next()),
                Err(error) if error.error_len().is_some() => break,
                Err(_) => {}
            }
        }
        Ok(Some(char::REPLACEMENT_CHARACTER))
    }

    fn show(&mut self, text: &str) -> io::Result<()> {
        self.terminal.write_all(text.as_bytes())?;
        self.terminal.flush()
    }
}

#[cfg(unix)]
impl Drop for RawTerminal {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        unsafe {
            libc::tcsetattr(self.terminal.as_raw_fd(), libc::TCSAFLUSH, &self.before);
        }
    }
}

#[cfg(windows)]
struct RawTerminal {
    input: std::fs::File,
    before: u32,
}

#[cfg(windows)]
impl RawTerminal {
    fn open() -> io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
            ENABLE_VIRTUAL_TERMINAL_INPUT, FlushConsoleInputBuffer, GetConsoleMode, SetConsoleMode,
        };
        let input = std::fs::File::options()
            .read(true)
            .write(true)
            .open("CONIN$")?;
        let mut before = 0;
        if unsafe { GetConsoleMode(input.as_raw_handle(), &mut before) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let raw = before
            & !(ENABLE_ECHO_INPUT
                | ENABLE_LINE_INPUT
                | ENABLE_PROCESSED_INPUT
                | ENABLE_VIRTUAL_TERMINAL_INPUT);
        if unsafe { SetConsoleMode(input.as_raw_handle(), raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        unsafe { FlushConsoleInputBuffer(input.as_raw_handle()) };
        Ok(Self { input, before })
    }

    fn next_unit(&mut self) -> io::Result<Option<u16>> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Console::ReadConsoleW;
        let mut unit = 0_u16;
        let mut read = 0;
        let taken = unsafe {
            ReadConsoleW(
                self.input.as_raw_handle(),
                (&raw mut unit).cast(),
                1,
                &mut read,
                std::ptr::null(),
            )
        };
        if taken == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((read == 1).then_some(unit))
    }
}

#[cfg(windows)]
impl Keys for RawTerminal {
    fn next_key(&mut self) -> io::Result<Option<char>> {
        let Some(first) = self.next_unit()? else {
            return Ok(None);
        };
        let mut units = vec![first];
        if (0xD800..0xDC00).contains(&first)
            && let Some(second) = self.next_unit()?
        {
            units.push(second);
        }
        Ok(char::decode_utf16(units)
            .next()
            .map(|key| key.unwrap_or(char::REPLACEMENT_CHARACTER)))
    }

    fn show(&mut self, text: &str) -> io::Result<()> {
        let mut output = io::stderr().lock();
        output.write_all(text.as_bytes())?;
        output.flush()
    }
}

#[cfg(windows)]
impl Drop for RawTerminal {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleMode(
                self.input.as_raw_handle(),
                self.before,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Typed {
        keys: std::vec::IntoIter<char>,
        shown: String,
    }

    impl Keys for Typed {
        fn next_key(&mut self) -> io::Result<Option<char>> {
            Ok(self.keys.next())
        }

        fn show(&mut self, text: &str) -> io::Result<()> {
            self.shown.push_str(text);
            Ok(())
        }
    }

    fn typed(text: &str, echo: bool) -> (Option<String>, String) {
        let mut keys = Typed {
            keys: text.chars().collect::<Vec<_>>().into_iter(),
            shown: String::new(),
        };
        let question = Question {
            kind: QuestionKind::Secret,
            destination: "me@lab".into(),
            text: "Password:".into(),
            after_a_cut: false,
        };
        let answer = read_answer(&mut keys, &question, echo).unwrap();
        (answer.map(|a| a.expose().to_owned()), keys.shown)
    }

    #[test]
    fn a_secret_is_never_echoed_and_can_be_corrected_or_given_up() {
        let asked = "SSH connection to me@lab\r\nPassword: \r\n";
        for (keys, answer) in [
            ("été\r", Some("été")),
            ("wrong\u{15}rihgt\u{8}\u{7f}\u{8}ght\n", Some("right")),
            ("\r", Some("")),
            ("half\u{3}", None),
            ("half\u{1b}", None),
            ("half", None),
        ] {
            let (given, shown) = typed(keys, false);
            assert_eq!(given.as_deref(), answer, "{keys:?}");
            assert_eq!(shown, asked);
        }
        assert!(typed("yes\r", true).1.contains("Password: yes"));
    }

    #[test]
    fn only_a_yes_or_the_fingerprint_trusts_a_host() {
        let given = |text: &str| confirmed(Secret::new(text.into()));
        for yes in ["y", "YES"] {
            assert_eq!(given(yes), Answer::Given(Secret::new("yes".into())));
        }
        let fingerprint = "SHA256:abc";
        assert_eq!(
            given(fingerprint),
            Answer::Given(Secret::new(fingerprint.into()))
        );
        for no in ["", "n", "no", "yess"] {
            assert_eq!(given(no), Answer::Refused, "{no:?}");
        }
    }
}
