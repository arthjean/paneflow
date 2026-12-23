use std::borrow::Cow;
use std::io::Write as _;

use base64::Engine as _;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};
use paneflow_terminal_ghostty::{DisplayTerminal, ImageLimits};

use crate::image_file::{ImageSources, Medium, Section};
use crate::image_ledger::{DELETE_EVERY_IMAGE, ImageLedger, MOST_IMAGE_OBJECTS};

pub(crate) const IMAGE_BYTES: usize = ImageLimits::SHARED.storage_bytes as usize;
const MAX_CONTROL_BYTES: usize = 1024;
const MAX_HELD_BYTES: usize = 64 * 1024;
const CHUNK_BYTES: usize = 4096;
const COMPRESS_FROM_BYTES: usize = 256 * 1024;
const FORGET_UNFINISHED_UPLOAD: &[u8] = b"Gq=2,t=f";
pub(crate) const NEXT_COMMAND: &[u8] = b"\x1b\\\x1b_";
const SLICE_OF_A_FULL_SCREEN: usize = 512;
const ESCAPE: u8 = 0x1b;
const STRING_TERMINATOR: u8 = 0x9c;
const PATHS: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Control(Vec<u8>),
    Path {
        control: Vec<u8>,
        payload: Vec<u8>,
    },
    Reading(Vec<u8>),
    Upload,
    Drop,
}

#[derive(Default)]
pub(crate) struct ImageRelay {
    state: State,
    unfinished_uploads: [Option<usize>; 2],
    on_alternate_screen: bool,
    ledgers: [ImageLedger; 2],
    wanted: Option<ImageRequest>,
    refuses_images: bool,
    worked_hard: bool,
}

pub(crate) struct ImageRequest {
    medium: Medium,
    path: Vec<u8>,
    section: Section,
}

impl ImageRequest {
    fn by(control: Control<'_>, payload: &[u8]) -> Result<Self, String> {
        let medium = control.medium().ok_or("the command names no file")?;
        if medium == Medium::File && (!control.has(b'f', b"100") || control.has(b'o', b"z")) {
            return Err("a file that is not temporary must be a PNG".into());
        }
        let length = control.number(b'S').filter(|length| *length > 0);
        Ok(Self {
            medium,
            path: PATHS.decode(payload).map_err(|error| error.to_string())?,
            section: Section {
                offset: control.number(b'O').unwrap_or(0),
                length: match medium {
                    #[cfg(unix)]
                    Medium::SharedMemory => length.or_else(|| control.pixel_bytes()),
                    _ => length,
                },
            },
        })
    }

    pub(crate) fn read(&self, sources: &ImageSources) -> Result<Vec<u8>, String> {
        sources
            .read(self.medium, &self.path, self.section, IMAGE_BYTES)
            .map_err(|error| error.to_string())
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Control<'a>(&'a [u8]);

impl<'a> Control<'a> {
    pub(crate) fn parse(control: &'a [u8]) -> Option<Self> {
        let pairs = control.strip_prefix(b"G")?;
        let parsed = Self(pairs);
        parsed
            .pairs()
            .all(|pair| matches!(pair, [key, b'=', value @ ..] if is_understood(*key, value)))
            .then_some(parsed)
    }

    pub(crate) fn pairs(self) -> impl Iterator<Item = &'a [u8]> {
        self.0
            .split(|byte| *byte == b',')
            .filter(move |_| !self.0.is_empty())
    }

    pub(crate) fn value(self, key: u8) -> Option<&'a [u8]> {
        self.pairs()
            .filter(|pair| pair[0] == key)
            .last()
            .map(|pair| &pair[2..])
    }

    pub(crate) fn number(self, key: u8) -> Option<u64> {
        let value = self.value(key)?;
        std::str::from_utf8(value)
            .ok()?
            .parse::<u32>()
            .ok()
            .map(u64::from)
    }

    #[cfg(unix)]
    fn pixel_bytes(self) -> Option<u64> {
        let channels = match self.value(b'f') {
            None | Some(b"32") => 4,
            Some(b"24") => 3,
            Some(_) => return None,
        };
        if self.value(b'o').is_some() {
            return None;
        }
        self.number(b's')?
            .checked_mul(self.number(b'v')?)?
            .checked_mul(channels)
    }

    pub(crate) fn has(self, key: u8, value: &[u8]) -> bool {
        self.value(key) == Some(value)
    }

    pub(crate) fn action(self) -> &'a [u8] {
        self.value(b'a').unwrap_or(b"t")
    }

    pub(crate) fn transmits(self) -> bool {
        matches!(self.action(), b"t" | b"T" | b"f")
    }

    fn medium(self) -> Option<Medium> {
        if !self.transmits() && self.action() != b"q" {
            return None;
        }
        match self.value(b't')? {
            b"f" => Some(Medium::File),
            b"t" => Some(Medium::TemporaryFile),
            #[cfg(unix)]
            b"s" => Some(Medium::SharedMemory),
            _ => None,
        }
    }

    pub(crate) fn is_direct(self) -> bool {
        self.value(b't').is_none_or(|medium| medium == b"d")
    }

    fn continues(self) -> bool {
        self.value(b'm').is_some_and(|more| more != b"0")
    }

    pub(crate) fn only_continues(self) -> bool {
        self.pairs().all(|pair| b"amq".contains(&pair[0]))
    }

    fn is_hard_work(self) -> bool {
        match self.action() {
            b"p" | b"d" | b"a" => false,
            b"t" | b"T" => {
                !self.continues()
                    && (self.only_continues()
                        || self.has(b'f', b"100")
                        || self.value(b'o').is_some())
            }
            _ => true,
        }
    }

    fn without_the_file(self) -> Vec<u8> {
        let mut kept = b"G".to_vec();
        for pair in self.pairs().filter(|pair| !b"tSOm".contains(&pair[0])) {
            if kept.len() > 1 {
                kept.push(b',');
            }
            kept.extend_from_slice(pair);
        }
        kept
    }
}

fn is_understood(key: u8, value: &[u8]) -> bool {
    match key {
        b'a' | b't' | b'd' | b'o' => matches!(value, [letter] if letter.is_ascii_alphabetic()),
        b'z' | b'H' | b'V' => {
            let digits = value.strip_prefix(b"-").unwrap_or(value);
            !digits.is_empty() && digits.iter().all(u8::is_ascii_digit)
        }
        _ if key.is_ascii_alphabetic() => {
            value.iter().all(u8::is_ascii_digit)
                && value.len() <= 10
                && std::str::from_utf8(value).is_ok_and(|value| value.parse::<u32>().is_ok())
        }
        _ => false,
    }
}

impl ImageRelay {
    pub(crate) fn command_started(&mut self, on_alternate_screen: bool) {
        self.on_alternate_screen = on_alternate_screen;
        self.state = State::Control(Vec::new());
    }

    fn unfinished_upload(&mut self) -> &mut Option<usize> {
        &mut self.unfinished_uploads[usize::from(self.on_alternate_screen)]
    }

    pub(crate) fn is_inside_a_command(&self) -> bool {
        !matches!(self.state, State::Idle)
    }

    fn ledger(&mut self) -> &mut ImageLedger {
        &mut self.ledgers[usize::from(self.on_alternate_screen)]
    }

    pub(crate) fn safe_slice(&self) -> usize {
        let objects = self.ledgers.iter().map(ImageLedger::objects).max();
        (MOST_IMAGE_OBJECTS * SLICE_OF_A_FULL_SCREEN)
            .checked_div(objects.unwrap_or(0))
            .unwrap_or(usize::MAX)
    }

    pub(crate) fn has_worked_hard(&mut self) -> bool {
        let counted = self.ledger().has_worked_hard();
        std::mem::take(&mut self.worked_hard) || counted
    }

    pub(crate) fn waits_for_an_image(&self) -> bool {
        matches!(self.state, State::Reading(_))
    }

    pub(crate) fn refuse_images(&mut self) {
        self.refuses_images = true;
    }

    pub(crate) fn refused_images_to_delete(
        &mut self,
        on_alternate_screen: bool,
    ) -> Option<Vec<u8>> {
        self.on_alternate_screen = on_alternate_screen;
        if !self.refuses_images || self.ledger().objects() == 0 {
            return None;
        }
        self.every_image_was_deleted();
        Some([b"\x1b_", DELETE_EVERY_IMAGE, b"\x1b\\"].concat())
    }

    fn every_image_was_deleted(&mut self) {
        self.ledger().everything_was_deleted();
        *self.unfinished_upload() = None;
    }

    fn room_for(&mut self, control: Control<'_>, terminal: Option<&DisplayTerminal>) -> Vec<u8> {
        let is_uploading = self.unfinished_upload().is_some();
        let deletions = self.ledger().make_room_for(control, is_uploading, terminal);
        if !deletions.is_empty() {
            *self.unfinished_upload() = None;
        }
        deletions
    }

    pub(crate) fn take_wanted_image(&mut self) -> Option<ImageRequest> {
        self.wanted.take()
    }

    pub(crate) fn image_was_read(
        &mut self,
        image: Result<Vec<u8>, String>,
        terminal: Option<&DisplayTerminal>,
    ) -> Vec<u8> {
        let held = match std::mem::take(&mut self.state) {
            State::Reading(held) => held,
            other => {
                self.state = other;
                return Vec::new();
            }
        };
        let image = image.unwrap_or_else(|why| {
            log::debug!("paneflow-host: an image named by a file is not shown: {why}");
            Vec::new()
        });
        let Some(control) = Control::parse(&held) else {
            return Vec::new();
        };
        self.worked_hard = true;
        if control.action() == b"q" {
            return query(control, &image);
        }
        let mut commands = self.room_for(control, terminal);
        *self.unfinished_upload() = None;
        commands.extend_from_slice(&transmission(control, &image));
        commands
    }

    pub(crate) fn terminal_was_reset(&mut self) {
        if self.is_inside_a_command() {
            self.state = State::Drop;
        }
        self.unfinished_uploads = [None; 2];
        self.ledgers = Default::default();
        self.wanted = None;
    }

    pub(crate) fn take_held(&mut self) -> Vec<u8> {
        match std::mem::take(&mut self.state) {
            State::Control(held) => held,
            State::Path { control, payload } => [control, payload].concat(),
            State::Idle | State::Reading(_) | State::Upload | State::Drop => Vec::new(),
        }
    }

    pub(crate) fn relay<'a>(
        &mut self,
        bytes: &'a [u8],
        terminal: Option<&DisplayTerminal>,
    ) -> (usize, Cow<'a, [u8]>) {
        let in_payload = matches!(self.state, State::Upload | State::Drop);
        let content = bytes
            .iter()
            .position(|byte| match *byte {
                0x18 | 0x1a | ESCAPE | 0x80..=0x9f => true,
                0x20..=0x7e => false,
                _ => !in_payload,
            })
            .unwrap_or(bytes.len());
        let end = bytes.get(content).copied();
        match std::mem::take(&mut self.state) {
            State::Idle => (0, Cow::Borrowed(&[])),
            State::Reading(held) => {
                self.state = State::Reading(held);
                (0, Cow::Borrowed(&[]))
            }
            State::Control(held) => self.control(held, &bytes[..content], end, terminal),
            State::Path {
                control,
                mut payload,
            } => {
                payload.extend_from_slice(&bytes[..content]);
                let relayed = match end {
                    Some(ESCAPE | STRING_TERMINATOR) => {
                        self.name_an_image(control, &payload, terminal)
                    }
                    None if control.len() + payload.len() <= MAX_HELD_BYTES => {
                        self.state = State::Path { control, payload };
                        Vec::new()
                    }
                    _ => [control, payload].concat(),
                };
                (content, Cow::Owned(relayed))
            }
            State::Upload => {
                let unfinished = self.unfinished_upload();
                let room = unfinished.map_or(content, |sent| (IMAGE_BYTES - sent).div_ceil(3) * 4);
                let passed = content.min(room);
                if let Some(sent) = unfinished {
                    *sent = (*sent + passed.div_ceil(4) * 3).min(IMAGE_BYTES);
                }
                if end.is_none() {
                    self.state = if passed < content {
                        State::Drop
                    } else {
                        State::Upload
                    };
                }
                (content, Cow::Borrowed(&bytes[..passed]))
            }
            State::Drop => {
                if end.is_none() {
                    self.state = State::Drop;
                }
                (content, Cow::Borrowed(&[]))
            }
        }
    }

    fn control<'a>(
        &mut self,
        mut held: Vec<u8>,
        content: &'a [u8],
        end: Option<u8>,
        terminal: Option<&DisplayTerminal>,
    ) -> (usize, Cow<'a, [u8]>) {
        let separator = content.iter().position(|byte| *byte == b';');
        let taken = separator.unwrap_or(content.len());
        held.extend_from_slice(&content[..taken]);
        let other_command = held.first().is_some_and(|first| *first != b'G');
        if other_command {
            return (taken, Cow::Owned(held));
        }
        if held.len() > MAX_CONTROL_BYTES {
            self.state = State::Drop;
            return (taken, Cow::Borrowed(&[]));
        }
        if separator.is_none() && end.is_none() {
            self.state = State::Control(held);
            return (taken, Cow::Borrowed(&[]));
        }
        if separator.is_some() && held.last() == Some(&b',') {
            held.pop();
        }
        if self.refuses_images || Control::parse(&held).is_none() {
            self.state = if end.is_some() && separator.is_none() {
                State::Idle
            } else {
                State::Drop
            };
            return (taken, Cow::Borrowed(&[]));
        }
        let Some(control) = Control::parse(&held) else {
            return (taken, Cow::Borrowed(&[]));
        };
        if control.medium().is_some() && separator.is_some() {
            held.push(b';');
            self.state = State::Path {
                control: held,
                payload: Vec::new(),
            };
            return (taken + 1, Cow::Borrowed(&[]));
        }
        self.worked_hard |= control.is_hard_work();
        let is_unnamed = control.action() == b"p" && control.number(b'p').unwrap_or(0) == 0;
        let mut commands = self.room_for(control, terminal);
        commands.extend_from_slice(&held);
        if is_unnamed {
            let name = self.ledger().name_for_a_placement();
            commands.extend_from_slice(format!(",p={name}").as_bytes());
        }
        if !control.transmits() {
            return (taken, Cow::Owned(commands));
        }
        if !control.is_direct() {
            *self.unfinished_upload() = None;
            return (taken, Cow::Owned(commands));
        }
        let continues = control.continues();
        self.direct(commands, taken, separator.is_some(), continues)
    }

    fn direct<'a>(
        &mut self,
        mut held: Vec<u8>,
        taken: usize,
        has_payload: bool,
        continues: bool,
    ) -> (usize, Cow<'a, [u8]>) {
        let unfinished = self.unfinished_upload();
        let sent = unfinished.unwrap_or(0);
        *unfinished = continues.then_some(sent);
        if has_payload {
            self.state = State::Upload;
            if sent >= IMAGE_BYTES {
                self.state = State::Drop;
                held.push(b';');
            }
        }
        if sent >= IMAGE_BYTES && continues {
            held.clear();
        }
        (taken, Cow::Owned(held))
    }

    fn name_an_image(
        &mut self,
        mut held: Vec<u8>,
        payload: &[u8],
        terminal: Option<&DisplayTerminal>,
    ) -> Vec<u8> {
        held.pop();
        let wanted = Control::parse(&held)
            .ok_or_else(|| "the command cannot be read".to_owned())
            .and_then(|control| ImageRequest::by(control, payload));
        self.state = State::Reading(held);
        match wanted {
            Ok(wanted) => {
                self.wanted = Some(wanted);
                Vec::new()
            }
            Err(why) => self.image_was_read(Err(why), terminal),
        }
    }
}

fn query(control: Control<'_>, image: &[u8]) -> Vec<u8> {
    let mut command = control.without_the_file();
    command.push(b';');
    if image.len().div_ceil(3) * 4 <= ImageLimits::SHARED.command_bytes {
        command.extend_from_slice(STANDARD.encode(image).as_bytes());
    }
    command
}

fn transmission(control: Control<'_>, image: &[u8]) -> Vec<u8> {
    let mut first = control.without_the_file();
    let compressed = if first.len() > 1 {
        compressed(control, image)
    } else {
        None
    };
    let image = match &compressed {
        Some(smaller) => {
            first.extend_from_slice(b",o=z");
            smaller.as_slice()
        }
        None => image,
    };
    let encoded = STANDARD.encode(image);
    let mut chunks = encoded.as_bytes().chunks(CHUNK_BYTES).peekable();
    let next: &[u8] = if control.action() == b"f" {
        b"Ga=f"
    } else {
        b"G"
    };
    let mut commands = Vec::with_capacity(encoded.len() + encoded.len() / 64 + held_room(&first));
    commands.extend_from_slice(FORGET_UNFINISHED_UPLOAD);
    commands.extend_from_slice(NEXT_COMMAND);
    commands.extend_from_slice(&first);
    let mut separator: &[u8] = if first.len() > 1 { b"," } else { b"" };
    if chunks.peek().is_none() {
        commands.push(b';');
    }
    while let Some(chunk) = chunks.next() {
        let more: &[u8] = if chunks.peek().is_some() {
            b"m=1;"
        } else {
            b"m=0;"
        };
        commands.extend_from_slice(separator);
        commands.extend_from_slice(more);
        commands.extend_from_slice(chunk);
        if chunks.peek().is_some() {
            commands.extend_from_slice(NEXT_COMMAND);
            commands.extend_from_slice(next);
            separator = if next.len() > 1 { b"," } else { b"" };
        }
    }
    commands
}

fn held_room(first: &[u8]) -> usize {
    FORGET_UNFINISHED_UPLOAD.len() + NEXT_COMMAND.len() + first.len() + CHUNK_BYTES
}

fn compressed(control: Control<'_>, image: &[u8]) -> Option<Vec<u8>> {
    if image.len() < COMPRESS_FROM_BYTES
        || control.has(b'f', b"100")
        || control.value(b'o').is_some()
    {
        return None;
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(image).ok()?;
    encoder
        .finish()
        .ok()
        .filter(|smaller| smaller.len() < image.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(relay: &mut ImageRelay, sources: &ImageSources) -> Vec<u8> {
        relay
            .take_wanted_image()
            .map(|wanted| relay.image_was_read(wanted.read(sources), None))
            .unwrap_or_default()
    }

    fn relayed(relay: &mut ImageRelay, command: &[u8], sources: &ImageSources) -> Vec<u8> {
        relay.command_started(false);
        let mut rest = command;
        let mut out = Vec::new();
        while relay.is_inside_a_command() && !rest.is_empty() {
            let (consumed, bytes) = relay.relay(rest, None);
            rest = &rest[consumed..];
            out.extend_from_slice(&bytes);
            out.extend_from_slice(&read(relay, sources));
        }
        out.extend_from_slice(rest);
        out
    }

    fn named(control: &str, path: &std::path::Path) -> Vec<u8> {
        let path = STANDARD.encode(crate::image_file::tests::path_bytes(path));
        format!("G{control};{path}\x1b\\").into_bytes()
    }

    #[test]
    fn a_command_that_names_no_file_passes_unchanged() {
        let sources = ImageSources::everywhere(Vec::new());
        for command in [
            "Ga=T,f=24,s=1,v=1;AAAA\x1b\\",
            "Gm=1;AA\nAA\x1b\\",
            "Ga=p,i=1,p=2\x1b\\",
            "Ga=d,t=f;eA==\x1b\\",
            #[cfg(windows)]
            "Ga=T,t=s;eA==\x1b\\",
            "G;AAAA\x1b\\",
            "Ga=T,t=f\x18",
            "Ga=T,t=f;eA==\x18",
            "other;text\x1b\\",
            "\x1b\\",
        ] {
            let relay = &mut ImageRelay::default();
            assert_eq!(
                relayed(relay, command.as_bytes(), &sources),
                command.as_bytes(),
                "{command:?}"
            );
            assert!(!relay.is_inside_a_command(), "{command:?}");
        }
    }

    #[test]
    fn a_command_the_engine_would_not_read_as_we_do_is_dropped() {
        let sources = ImageSources::everywhere(Vec::new());
        for control in [
            "broken",
            "1=2,m=1",
            "a=84,i=1",
            "a=p,i=a",
            "a=p,i=+1",
            "a=p,i=1_0",
            "a=p,i=",
            "a=p,i=4294967296",
            "a=p,i=00000000001",
            "a=p,,i=1",
            "a=p,xy=1",
        ] {
            let relay = &mut ImageRelay::default();
            let command = format!("G{control};AAAA\x1b\\");
            assert_eq!(
                relayed(relay, command.as_bytes(), &sources),
                b"\x1b\\",
                "{control}"
            );
        }
        let relay = &mut ImageRelay::default();
        assert_eq!(
            relayed(relay, b"Ga=T,z=-1,;AAAA\x1b\\", &sources),
            b"Ga=T,z=-1;AAAA\x1b\\"
        );
    }

    #[test]
    fn a_file_becomes_chunks_that_keep_the_identity_of_the_command() {
        let folder = tempfile::tempdir().unwrap();
        let sources = ImageSources::everywhere(vec![folder.path().to_path_buf()]);
        let path = folder.path().join("tty-graphics-protocol-1");
        let show = |control: &str, bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            let command = named(control, &path);
            String::from_utf8(relayed(&mut ImageRelay::default(), &command, &sources)).unwrap()
        };
        let chunk = "A".repeat(CHUNK_BYTES);
        assert_eq!(
            show("a=T,t=t,i=9,S=3073,q=1,m=0", &[0; 3073]),
            format!("Gq=2,t=f\x1b\\\x1b_Ga=T,i=9,q=1,m=1;{chunk}\x1b\\\x1b_Gm=0;AA==\x1b\\")
        );
        assert!(show("a=f,t=t,i=9", &[0; 3073]).contains("\x1b_Ga=f,m=0;AA=="));
        std::fs::write(
            folder.path().join("shown.png"),
            crate::image_file::tests::png(),
        )
        .unwrap();
        let command = named("a=T,f=100,t=f,i=9", &folder.path().join("shown.png"));
        let whole = relayed(&mut ImageRelay::default(), &command, &sources);
        for cut in 0..command.len() {
            let relay = &mut ImageRelay::default();
            relay.command_started(false);
            let mut parts = Vec::new();
            for mut rest in [&command[..cut], &command[cut..]] {
                while relay.is_inside_a_command() && !rest.is_empty() {
                    let (consumed, bytes) = relay.relay(rest, None);
                    parts.extend_from_slice(&bytes);
                    parts.extend_from_slice(&read(relay, &sources));
                    rest = &rest[consumed..];
                }
                parts.extend_from_slice(rest);
            }
            assert_eq!(parts, whole, "cut at {cut}");
        }
        assert_eq!(show("a=q,t=t,i=9", &[0; 3]), "Ga=q,i=9;AAAA\x1b\\");
        let plain = show("a=T,t=t,i=9,s=512,v=512", &[7; 512 * 512 * 4]);
        assert!(plain.len() < 16 * 1024, "{} bytes", plain.len());
        assert!(plain.contains("v=512,o=z,m=1;"));
    }

    #[test]
    fn no_form_of_a_chunk_gets_past_the_limit_of_one_upload() {
        let sources = ImageSources::everywhere(Vec::new());
        let payload = "A".repeat(4 * 1024 * 1024);
        for control in ["Gm=1", "Gm=10", "Gq=2,m=1"] {
            for separator in ["", "\n"] {
                let relay = &mut ImageRelay::default();
                let mut passed = 0;
                for _ in 0..20 {
                    let command = format!("{control};{separator}{payload}\x1b\\");
                    passed += relayed(relay, command.as_bytes(), &sources).len();
                }
                let most = IMAGE_BYTES / 3 * 4 + 4096;
                assert!(passed < most, "{control:?} {separator:?}: {passed}");
                assert_eq!(relayed(relay, b"Gm=0;AAAA\x1b\\", &sources), b"Gm=0;\x1b\\");
                assert_eq!(
                    relayed(relay, b"Gm=0;AAAA\x1b\\", &sources),
                    b"Gm=0;AAAA\x1b\\"
                );
            }
        }
        let endless = format!("G{}m=1;{payload}\x1b\\", "m=1,".repeat(1000));
        let relay = &mut ImageRelay::default();
        assert_eq!(relayed(relay, endless.as_bytes(), &sources), b"\x1b\\");
    }
}
