use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{CliError, EXIT_OK};

const FOLLOW_POLL: Duration = Duration::from_millis(200);
const CHUNK: usize = 64 * 1024;

#[derive(clap::Args, Debug)]
pub struct LogsArgs {
    #[arg(
        long,
        short,
        help = "Keep printing what the server logs until interrupted"
    )]
    follow: bool,
    #[arg(
        long,
        short = 'n',
        value_name = "N",
        default_value_t = 100,
        conflicts_with = "all",
        help = "Start with the last N lines"
    )]
    lines: usize,
    #[arg(long, help = "Start with the whole log")]
    all: bool,
    #[arg(
        long,
        value_name = "DIR",
        help = "Read the log of the server of this state home (defaults to PANEFLOW_HOME or ~/.paneflow)"
    )]
    state_dir: Option<PathBuf>,
}

fn start_of_last_lines(file: &mut File, lines: usize) -> io::Result<u64> {
    let end = file.seek(SeekFrom::End(0))?;
    if lines == 0 {
        return Ok(end);
    }
    let mut position = end;
    let mut found = 0;
    let mut chunk = vec![0; CHUNK];
    while position > 0 {
        let size = position.min(CHUNK as u64);
        position -= size;
        file.seek(SeekFrom::Start(position))?;
        let part = &mut chunk[..size as usize];
        file.read_exact(part)?;
        for (at, _) in part
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, byte)| **byte == b'\n')
        {
            let after = position + at as u64 + 1;
            if after == end {
                continue;
            }
            found += 1;
            if found == lines {
                return Ok(after);
            }
        }
    }
    Ok(0)
}

fn print_from(path: &Path, start: u64, output: &mut impl Write) -> io::Result<u64> {
    let mut file = File::open(path)?;
    let start = if file.metadata()?.len() < start {
        0
    } else {
        start
    };
    file.seek(SeekFrom::Start(start))?;
    let printed = io::copy(&mut file, output)?;
    output.flush()?;
    Ok(start + printed)
}

pub fn run(asked: LogsArgs) -> Result<i32, CliError> {
    let home = super::server::home_named(asked.state_dir)?;
    let path = paneflow_host::bootstrap::log_path_in(&home);
    let failed = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => CliError::runtime(format!(
            "no server started in the background has logged to {}",
            path.display()
        )),
        _ => CliError::runtime(format!("{}: {error}", path.display())),
    };
    let mut position = if asked.all {
        0
    } else {
        File::open(&path)
            .and_then(|mut file| start_of_last_lines(&mut file, asked.lines))
            .map_err(failed)?
    };
    let mut output = io::stdout().lock();
    loop {
        position = match print_from(&path, position, &mut output) {
            Ok(position) => position,
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(EXIT_OK),
            Err(error) => return Err(failed(error)),
        };
        if !asked.follow {
            return Ok(EXIT_OK);
        }
        std::thread::sleep(FOLLOW_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_lines_are_found_across_chunks_and_a_shortened_log_is_read_again() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("host.log");
        let long = "x".repeat(CHUNK + 10);
        std::fs::write(&path, format!("one\n{long}\nthree\nfour\n")).unwrap();
        let last = |lines| {
            let start = start_of_last_lines(&mut File::open(&path).unwrap(), lines).unwrap();
            let mut printed = Vec::new();
            print_from(&path, start, &mut printed).unwrap();
            String::from_utf8(printed).unwrap()
        };
        assert_eq!(last(0), "");
        assert_eq!(last(1), "four\n");
        assert_eq!(last(3), format!("{long}\nthree\nfour\n"));
        assert_eq!(last(9), std::fs::read_to_string(&path).unwrap());
        let mut printed = Vec::new();
        std::fs::write(&path, "fresh\n").unwrap();
        assert_eq!(print_from(&path, 5000, &mut printed).unwrap(), 6);
        assert_eq!(printed, b"fresh\n");
    }
}
