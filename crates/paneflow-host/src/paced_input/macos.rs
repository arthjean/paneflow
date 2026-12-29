use std::io::{self, Write};
use std::os::fd::{AsRawFd as _, BorrowedFd, OwnedFd};

use super::{Modes, Terminal};

const DISABLED: u8 = 0xff;

pub(crate) struct OpenTerminal {
    master: OwnedFd,
    writer: Box<dyn Write + Send>,
}

impl OpenTerminal {
    pub(crate) fn new(master: BorrowedFd<'_>, writer: Box<dyn Write + Send>) -> io::Result<Self> {
        Ok(Self {
            master: master.try_clone_to_owned()?,
            writer,
        })
    }
}

impl Terminal for OpenTerminal {
    fn modes(&self) -> io::Result<Modes> {
        let mut attributes = std::mem::MaybeUninit::<libc::termios>::uninit();
        checked(unsafe { libc::tcgetattr(self.master.as_raw_fd(), attributes.as_mut_ptr()) })?;
        Ok(modes_of(&unsafe { attributes.assume_init() }))
    }

    fn unread(&self) -> io::Result<usize> {
        let mut count: libc::c_int = 0;
        checked(unsafe { libc::ioctl(self.master.as_raw_fd(), libc::FIONREAD, &mut count) })?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    fn drop_unread(&self) -> io::Result<()> {
        checked(unsafe { libc::tcflush(self.master.as_raw_fd(), libc::TCIFLUSH) })
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes)?;
        self.writer.flush()
    }
}

fn checked(result: libc::c_int) -> io::Result<()> {
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn modes_of(attributes: &libc::termios) -> Modes {
    let keys = |indexes: &[usize]| -> Vec<u8> {
        let keys = indexes.iter().map(|index| attributes.c_cc[*index]);
        keys.filter(|key| *key != DISABLED).collect()
    };
    let signal_keys = keys(&[libc::VINTR, libc::VQUIT, libc::VSUSP]);
    let mut line_ends = keys(&[libc::VEOF, libc::VEOL, libc::VEOL2]);
    line_ends.push(b'\n');
    if attributes.c_iflag & libc::ICRNL != 0 {
        line_ends.push(b'\r');
    }
    let mut line_edits = keys(&[
        libc::VERASE,
        libc::VKILL,
        libc::VWERASE,
        libc::VREPRINT,
        libc::VLNEXT,
        libc::VDISCARD,
        libc::VSTATUS,
        libc::VSTART,
        libc::VSTOP,
    ]);
    line_edits.extend_from_slice(&signal_keys);
    Modes {
        by_line: attributes.c_lflag & libc::ICANON != 0,
        line_ends,
        line_edits,
        signals: if attributes.c_lflag & libc::ISIG != 0 {
            signal_keys
        } else {
            Vec::new()
        },
        signals_keep_unread: attributes.c_lflag & libc::NOFLSH != 0,
        least_read: usize::from(attributes.c_cc[libc::VMIN]),
    }
}
