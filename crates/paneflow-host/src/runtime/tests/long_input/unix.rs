use std::fs::File;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::OpenOptionsExt as _;

use super::*;

const PATIENCE: Duration = Duration::from_secs(120);

pub(super) struct Reader(pub(super) File);

impl Reader {
    pub(super) fn of(pty: &portable_pty::PtyPair) -> Self {
        let name = pty.master.tty_name().expect("the terminal has a name");
        let program = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
            .open(name)
            .expect("a program opens the terminal");
        Self(program)
    }

    pub(super) fn read_by_line(&self, by_line: bool) {
        let mut attributes = std::mem::MaybeUninit::<libc::termios>::uninit();
        let known = unsafe { libc::tcgetattr(self.0.as_raw_fd(), attributes.as_mut_ptr()) };
        assert_eq!(known, 0, "{}", std::io::Error::last_os_error());
        let mut attributes = unsafe { attributes.assume_init() };
        attributes.c_lflag &= !(libc::ICANON | libc::ECHO);
        attributes.c_iflag &= !libc::ICRNL;
        if by_line {
            attributes.c_lflag |= libc::ICANON;
            attributes.c_iflag |= libc::ICRNL;
        }
        attributes.c_cc[libc::VMIN] = 1;
        attributes.c_cc[libc::VTIME] = 0;
        let set = unsafe { libc::tcsetattr(self.0.as_raw_fd(), libc::TCSANOW, &attributes) };
        assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
    }

    pub(super) fn unread(&self) -> usize {
        unread_of(self.0.as_raw_fd())
    }

    pub(super) fn read(&mut self, most: usize) -> Vec<u8> {
        let mut bytes = vec![0; most];
        let count = self.0.read(&mut bytes).unwrap_or(0);
        bytes.truncate(count);
        bytes
    }
}

pub(super) fn unread_of(terminal: std::os::fd::RawFd) -> usize {
    let mut count: libc::c_int = 0;
    let known = unsafe { libc::ioctl(terminal, libc::FIONREAD, &mut count) };
    assert_eq!(known, 0, "{}", std::io::Error::last_os_error());
    usize::try_from(count).unwrap()
}

pub(super) fn terminal() -> portable_pty::PtyPair {
    crate::pty::open(pty_size(80, 24, DEFAULT_CELL)).expect("a terminal opens")
}

fn first_difference(read: &str, sent: &str) -> String {
    let (mut read_lines, mut sent_lines) = (read.lines(), sent.lines());
    for number in 0.. {
        let (got, wanted) = (read_lines.next(), sent_lines.next());
        if got != wanted {
            return format!(
                "line {number} is {got:?} instead of {wanted:?}; {} bytes arrived of {}",
                read.len(),
                sent.len()
            );
        }
        if wanted.is_none() {
            break;
        }
    }
    "nothing differs".into()
}

fn what_the_kernel_does() -> String {
    #[cfg(target_os = "macos")]
    return macos::what_the_kernel_does();
    #[cfg(not(target_os = "macos"))]
    String::new()
}

#[test]
fn a_long_text_crosses_a_terminal_whole_as_its_reader_goes_in_and_out_of_line_mode() {
    let pty = terminal();
    let mut reader = Reader::of(&pty);
    reader.read_by_line(false);
    let mut to = WrittenTo::program_of(pty.master.as_ref()).expect("the writer opens");
    let shared = Shared::new(MAX_OUTPUT_TAIL_BYTES);
    let text = numbered_lines(400);
    let (tx, rx) = channel();
    write_pty(
        &mut Some(tx.clone()),
        &shared,
        None,
        text.clone().into_bytes(),
        Report::default(),
    )
    .expect("the text is accepted");
    let writing = std::thread::spawn(move || write_pty_queue(&mut to, &rx, &shared));

    let mut read = Vec::new();
    let deadline = Instant::now() + PATIENCE;
    let mut quiet_since = Instant::now();
    while read.len() < text.len()
        && Instant::now() < deadline
        && quiet_since.elapsed() < PATIENCE / 6
    {
        let Some(byte) = reader.read(1).pop() else {
            std::thread::sleep(Duration::from_micros(100));
            continue;
        };
        quiet_since = Instant::now();
        read.push(if byte == b'\r' { b'\n' } else { byte });
        if read.last() == Some(&b'\n') {
            reader.read_by_line(true);
            reader.unread();
            reader.read_by_line(false);
        }
    }
    drop(tx);
    drop(reader);
    drop(pty);
    let sent = text.replace('\r', "\n");
    let read = String::from_utf8_lossy(&read);
    assert!(
        read == sent,
        "{}\n{}",
        first_difference(&read, &sent),
        what_the_kernel_does()
    );
    writing.join().expect("the writer ends");
}

#[test]
fn enter_sent_apart_from_a_long_line_follows_it_whole_when_line_mode_ends() {
    let pty = terminal();
    let mut reader = Reader::of(&pty);
    reader.read_by_line(true);
    let mut to = WrittenTo::program_of(pty.master.as_ref()).expect("the writer opens");
    let shared = Shared::new(MAX_OUTPUT_TAIL_BYTES);
    let line = numbered_lines(120).replace('\r', " ");
    let (tx, rx) = channel();
    let mut writer = Some(tx);
    for input in [line.as_bytes(), b"\r"] {
        write_pty(
            &mut writer,
            &shared,
            None,
            input.to_vec(),
            Report::default(),
        )
        .expect("the input is accepted");
    }
    let accounting = Arc::clone(&shared);
    let writing = std::thread::spawn(move || write_pty_queue(&mut to, &rx, &accounting));
    wait_until(Duration::from_millis(300), || {
        shared.input_queued_bytes.load(Ordering::Acquire) == 0
    });
    reader.read_by_line(false);

    let mut read = Vec::new();
    wait_until(PATIENCE / 6, || {
        read.extend(reader.read(4096));
        read.len() > line.len()
    });
    drop(writer);
    drop(reader);
    drop(pty);
    let sent = format!("{line}\n");
    let read = String::from_utf8_lossy(&read).replace('\r', "\n");
    assert!(
        read == sent,
        "{}\n{}",
        first_difference(&read, &sent),
        what_the_kernel_does()
    );
    writing.join().expect("the writer ends");
}

fn commands_reach(shell: &str, args: &[&str]) {
    if !std::path::Path::new(shell).exists() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let mut spec = echo_shell_spec(80, 24);
    spec.shell = shell.into();
    spec.args = args.iter().map(ToString::to_string).collect();
    spec.cwd = home.path().to_path_buf();
    let folder = home.path().to_string_lossy().into_owned();
    for name in ["HOME", "ZDOTDIR"] {
        spec.env.insert(name.into(), folder.clone());
    }
    let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
        .expect("the shell starts");
    let arrived = home.path().join("arrived");
    let done = home.path().join("done");
    let lines: Vec<String> = (0..400).map(|n| format!("{n:04} {n:010}")).collect();
    let commands: String = lines
        .iter()
        .map(|line| format!("echo {line} >>arrived\r"))
        .chain(["echo >done\r".to_owned()])
        .collect();
    runtime
        .input(b"echo READY >started\r".to_vec())
        .expect("the shell takes a first command");
    let started = wait_until(PATIENCE, || home.path().join("started").exists());
    runtime
        .input(commands.into_bytes())
        .expect("the text is accepted");
    let finished = wait_until(PATIENCE, || done.exists());
    let waiting = runtime.resources().input_queued_bytes;
    let _ = runtime.stop();

    let read = std::fs::read_to_string(&arrived).unwrap_or_default();
    let sent = lines.join("\n") + "\n";
    assert!(
        read == sent && finished,
        "{shell}: started {started}, finished {finished}, {waiting} bytes never written; {}\n{}",
        first_difference(&read, &sent),
        what_the_kernel_does()
    );
}

#[test]
fn many_commands_sent_at_once_all_run_in_order_in_bash() {
    commands_reach("/bin/bash", &["--noprofile", "--norc", "-i"]);
}

#[test]
fn many_commands_sent_at_once_all_run_in_order_in_zsh() {
    commands_reach("/bin/zsh", &["-f", "-i"]);
}
