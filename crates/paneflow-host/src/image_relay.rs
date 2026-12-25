use std::borrow::Cow;
use std::io::Write as _;

use base64::Engine as _;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};
use paneflow_terminal_ghostty::{DisplayTerminal, ImageLimits, KittyGraphics};

use crate::image_control::{Control, ControlParser};
use crate::image_file::{ImageSources, Medium, Section};
use crate::image_ledger::{DELETE_EVERY_IMAGE, ImageLedger, MOST_IMAGE_OBJECTS};

pub(crate) const IMAGE_BYTES: usize = ImageLimits::SHARED.storage_bytes as usize;
const MAX_CONTROL_BYTES: usize = 1024;
const MAX_HELD_BYTES: usize = 64 * 1024;
const CHUNK_BYTES: usize = 4096;
const COMPRESS_FROM_BYTES: usize = 256 * 1024;
pub(crate) const FORGET_UNFINISHED_UPLOAD: &[u8] = b"Gq=2,t=f";
pub(crate) const NEXT_COMMAND: &[u8] = b"\x1b\\\x1b_";
const SLICE_OF_A_FULL_SCREEN: usize = 512;
pub(crate) const ESCAPE: u8 = 0x1b;
pub(crate) const STRING_TERMINATOR: u8 = 0x9c;
const PATHS: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Control(Held),
    Prepared {
        held: Box<Held>,
        control: Control,
        has_payload: bool,
    },
    Path {
        control: Control,
        payload: Vec<u8>,
    },
    Reading(Control),
    Upload,
    Drop,
}

struct Held {
    parser: ControlParser,
    bytes: Vec<u8>,
    is_whole: bool,
}

impl Default for Held {
    fn default() -> Self {
        Self {
            parser: ControlParser::default(),
            bytes: Vec::new(),
            is_whole: true,
        }
    }
}

impl Held {
    fn push(&mut self, byte: u8) {
        if self.bytes.is_empty() {
            self.bytes.push(byte);
            return;
        }
        self.parser.feed(byte);
        if self.parser.reached_the_payload() {
            return;
        }
        if self.bytes.len() < MAX_CONTROL_BYTES {
            self.bytes.push(byte);
        } else {
            self.is_whole = false;
        }
    }

    fn into_bytes(self, control: &Control, is_unchanged: bool) -> Vec<u8> {
        if self.is_whole && is_unchanged {
            self.bytes
        } else {
            control.encode()
        }
    }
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
    awaits_an_outcome: bool,
}

pub(crate) struct ImageRequest(Result<NamedImage, String>);

struct NamedImage {
    medium: Medium,
    path: Vec<u8>,
    section: Section,
}

impl NamedImage {
    fn by(control: &Control, path: Vec<u8>) -> Result<Self, String> {
        let medium = named_medium(control).ok_or("the command names no file")?;
        if medium == Medium::File && (control.number(b'f') != 100 || control.get(b'o').is_some()) {
            return Err("a file that is not temporary must be a PNG".into());
        }
        let length = control
            .get(b'S')
            .filter(|length| *length > 0)
            .map(u64::from);
        Ok(Self {
            medium,
            path,
            section: Section {
                offset: u64::from(control.number(b'O')),
                length: match medium {
                    #[cfg(unix)]
                    Medium::SharedMemory => length.or_else(|| pixel_bytes(control)),
                    _ => length,
                },
            },
        })
    }
}

impl ImageRequest {
    pub(crate) fn read(&self, sources: &ImageSources) -> Result<Vec<u8>, String> {
        let image = self.0.as_ref().map_err(Clone::clone)?;
        sources
            .read(image.medium, &image.path, image.section, IMAGE_BYTES)
            .map_err(|error| error.to_string())
    }
}

#[cfg(unix)]
fn pixel_bytes(control: &Control) -> Option<u64> {
    let channels = match control.number(b'f') {
        0 | 32 => 4,
        24 => 3,
        _ => return None,
    };
    if control.get(b'o').is_some() {
        return None;
    }
    u64::from(control.get(b's')?)
        .checked_mul(u64::from(control.get(b'v')?))?
        .checked_mul(channels)
}

fn named_medium(control: &Control) -> Option<Medium> {
    if !control.transmits() && control.action() != b'q' {
        return None;
    }
    match control.medium() {
        b'f' => Some(Medium::File),
        b't' => Some(Medium::TemporaryFile),
        #[cfg(unix)]
        b's' => Some(Medium::SharedMemory),
        _ => None,
    }
}

fn is_hard_work(control: &Control) -> bool {
    match control.action() {
        b'p' | b'd' | b'a' => false,
        b't' | b'T' => {
            !control.continues()
                && (control.only_continues()
                    || control.number(b'f') == 100
                    || control.get(b'o').is_some())
        }
        _ => true,
    }
}

fn without_the_file(control: &Control) -> Control {
    let mut kept = *control;
    b"tSOm".iter().for_each(|key| kept.remove(*key));
    kept
}

fn ends_a_command(byte: u8) -> bool {
    matches!(byte, 0x18 | 0x1a | ESCAPE | 0x80..=0x97 | 0x99..=0x9d)
}

fn completes_a_command(byte: u8) -> bool {
    matches!(byte, ESCAPE | STRING_TERMINATOR)
}

fn graphics_of(terminal: Option<&DisplayTerminal>) -> Option<KittyGraphics<'_>> {
    terminal.and_then(|terminal| terminal.kitty_graphics().ok().flatten())
}

impl ImageRelay {
    pub(crate) fn command_started(&mut self, on_alternate_screen: bool) {
        self.on_alternate_screen = on_alternate_screen;
        self.state = State::Control(Held::default());
        self.awaits_an_outcome = false;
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

    #[cfg(test)]
    pub(crate) fn ledger_sizes(&self) -> impl Iterator<Item = (&'static str, usize)> {
        self.ledgers.iter().flat_map(ImageLedger::sizes)
    }

    pub(crate) fn has_worked_hard(&mut self) -> bool {
        std::mem::take(&mut self.worked_hard)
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

    pub(crate) fn count_again_when_due(&mut self, terminal: &mut DisplayTerminal) -> Vec<u8> {
        self.ledger().get_to_know(terminal);
        if !self.ledger().is_due() {
            return Vec::new();
        }
        self.worked_hard = true;
        let commands = self.ledger().count_again(terminal);
        if !commands.is_empty() {
            *self.unfinished_upload() = None;
        }
        commands
    }

    pub(crate) fn awaits_an_outcome(&self) -> bool {
        self.awaits_an_outcome && matches!(self.state, State::Idle)
    }

    pub(crate) fn reply(&mut self, reply: Vec<u8>) -> Vec<u8> {
        self.ledger().reply(reply)
    }

    pub(crate) fn command_ended(&mut self, terminal: &mut DisplayTerminal, end: u8) -> Vec<u8> {
        self.awaits_an_outcome = false;
        if !self.ledger().settle(terminal, end) {
            *self.unfinished_upload() = None;
        }
        self.ledger().take_correction()
    }

    fn prepare(&mut self, control: Control, terminal: Option<&DisplayTerminal>) -> Control {
        match graphics_of(terminal) {
            Some(graphics) => {
                self.awaits_an_outcome = true;
                self.ledger().prepare(control, &graphics)
            }
            None => control,
        }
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
        self.worked_hard = true;
        let control = self.prepare(held, terminal);
        if control.action() == b'q' {
            return query(&control, &image);
        }
        if control.names_an_image_twice() {
            return without_the_file(&control).encode();
        }
        transmission(&control, &image)
    }

    pub(crate) fn terminal_was_reset(&mut self) {
        if self.is_inside_a_command() {
            self.state = State::Drop;
        }
        self.awaits_an_outcome = false;
        self.wanted = None;
        self.program_reset_the_terminal();
    }

    pub(crate) fn program_reset_the_terminal(&mut self) {
        self.unfinished_uploads = [None; 2];
        self.ledgers = std::array::from_fn(|_| ImageLedger::of_an_empty_screen());
    }

    pub(crate) fn take_held(&mut self) -> Vec<u8> {
        match std::mem::take(&mut self.state) {
            State::Control(held) if held.is_whole => held.bytes,
            State::Prepared { held, control, .. } => held.into_bytes(&control, true),
            State::Path { control, payload } => [control.encode(), vec![b';'], payload].concat(),
            State::Control(_) => b"G".to_vec(),
            State::Idle | State::Reading(_) | State::Upload | State::Drop => Vec::new(),
        }
    }

    pub(crate) fn relay<'a>(
        &mut self,
        bytes: &'a [u8],
        terminal: Option<&DisplayTerminal>,
    ) -> (usize, Cow<'a, [u8]>) {
        let content = bytes
            .iter()
            .position(|byte| ends_a_command(*byte))
            .unwrap_or(bytes.len());
        let end = bytes.get(content).copied();
        match std::mem::take(&mut self.state) {
            State::Idle => (0, Cow::Borrowed(&[])),
            State::Reading(held) => {
                self.state = State::Reading(held);
                (0, Cow::Borrowed(&[]))
            }
            State::Control(held) => self.control(held, &bytes[..content], end, terminal),
            State::Prepared {
                held,
                control,
                has_payload,
            } => {
                let relayed = self.pass(*held, control, has_payload, terminal);
                (0, Cow::Owned(relayed))
            }
            State::Path {
                control,
                mut payload,
            } => {
                payload.extend_from_slice(&bytes[..content]);
                let relayed = match end {
                    Some(end) if completes_a_command(end) => self.name_an_image(control, &payload),
                    None if payload.len() <= MAX_HELD_BYTES => {
                        self.state = State::Path { control, payload };
                        Vec::new()
                    }
                    None => {
                        self.state = State::Drop;
                        Vec::new()
                    }
                    Some(_) => [control.encode(), vec![b';'], payload].concat(),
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
        mut held: Held,
        content: &'a [u8],
        end: Option<u8>,
        terminal: Option<&DisplayTerminal>,
    ) -> (usize, Cow<'a, [u8]>) {
        let mut taken = content.len();
        for (at, byte) in content.iter().enumerate() {
            if !byte.is_ascii() {
                continue;
            }
            if held.bytes.is_empty() && *byte != b'G' {
                return (at, Cow::Borrowed(&[]));
            }
            held.push(*byte);
            if held.parser.reached_the_payload() {
                taken = at;
                break;
            }
        }
        let has_payload = held.parser.reached_the_payload();
        if !has_payload && end.is_none() {
            self.state = State::Control(held);
            return (taken, Cow::Borrowed(&[]));
        }
        if held.bytes.is_empty() {
            return (taken, Cow::Borrowed(&[]));
        }
        if has_payload && held.bytes.last() == Some(&b',') {
            held.bytes.pop();
        }
        let control = held.parser.clone().finish();
        let Some(control) = control.filter(|_| !self.refuses_images) else {
            if has_payload {
                self.state = State::Drop;
            }
            return (taken, Cow::Borrowed(&[]));
        };
        if named_medium(&control).is_some() && has_payload {
            self.state = State::Path {
                control,
                payload: Vec::new(),
            };
            return (taken + 1, Cow::Borrowed(&[]));
        }
        let is_empty = taken + usize::from(has_payload) >= content.len();
        let will_run = is_empty && end.is_some_and(completes_a_command);
        if let Some(graphics) = graphics_of(terminal)
            && let Some(before) = self
                .ledger()
                .command_to_run_before(&control, will_run, &graphics)
        {
            self.state = State::Prepared {
                held: Box::new(held),
                control,
                has_payload,
            };
            return (taken, Cow::Owned(before));
        }
        (
            taken,
            Cow::Owned(self.pass(held, control, has_payload, terminal)),
        )
    }

    fn pass(
        &mut self,
        held: Held,
        control: Control,
        has_payload: bool,
        terminal: Option<&DisplayTerminal>,
    ) -> Vec<u8> {
        self.worked_hard |= is_hard_work(&control);
        let prepared = self.prepare(control, terminal);
        let bytes = held.into_bytes(&prepared, prepared == control);
        if has_payload {
            self.state = State::Upload;
        }
        if !control.transmits() || control.names_an_image_twice() {
            return bytes;
        }
        if !control.is_direct() {
            *self.unfinished_upload() = None;
            return bytes;
        }
        self.direct(bytes, has_payload, control.continues())
    }

    fn direct(&mut self, mut held: Vec<u8>, has_payload: bool, continues: bool) -> Vec<u8> {
        let may_go_on = continues || self.awaits_an_outcome;
        let unfinished = self.unfinished_upload();
        let sent = unfinished.unwrap_or(0);
        *unfinished = may_go_on.then_some(sent);
        if has_payload && sent >= IMAGE_BYTES {
            self.state = State::Drop;
            held.push(b';');
        }
        if sent >= IMAGE_BYTES && continues {
            held.clear();
            self.awaits_an_outcome = false;
        }
        held
    }

    fn name_an_image(&mut self, control: Control, payload: &[u8]) -> Vec<u8> {
        let encoded: Vec<u8> = payload
            .iter()
            .copied()
            .filter(|byte| byte.is_ascii() && !byte.is_ascii_whitespace())
            .collect();
        let Ok(path) = PATHS.decode(encoded) else {
            return Vec::new();
        };
        self.wanted = Some(ImageRequest(NamedImage::by(&control, path)));
        self.state = State::Reading(control);
        if !control.transmits() || control.names_an_image_twice() {
            return Vec::new();
        }
        *self.unfinished_upload() = None;
        self.ledger().upload_ended();
        [FORGET_UNFINISHED_UPLOAD, NEXT_COMMAND].concat()
    }
}

fn query(control: &Control, image: &[u8]) -> Vec<u8> {
    let mut command = without_the_file(control).encode();
    command.push(b';');
    if image.len().div_ceil(3) * 4 <= ImageLimits::SHARED.command_bytes {
        command.extend_from_slice(STANDARD.encode(image).as_bytes());
    }
    command
}

fn transmission(control: &Control, image: &[u8]) -> Vec<u8> {
    let mut first = without_the_file(control).encode();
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
    let next: &[u8] = if control.action() == b'f' {
        b"Ga=f"
    } else {
        b"G"
    };
    let mut commands = Vec::with_capacity(encoded.len() + encoded.len() / 64 + held_room(&first));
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
    NEXT_COMMAND.len() + first.len() + CHUNK_BYTES
}

fn compressed(control: &Control, image: &[u8]) -> Option<Vec<u8>> {
    if image.len() < COMPRESS_FROM_BYTES
        || control.number(b'f') == 100
        || control.get(b'o').is_some()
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
    fn a_command_the_engine_refuses_is_dropped() {
        let sources = ImageSources::everywhere(Vec::new());
        for control in [
            "x=99999999999",
            "1=2x,m=1",
            "a=84_,i=1",
            "a=e,i=1",
            "a=p,i=",
            "a=p,i=4294967296",
            "a=p,i=-1",
            "a=p,z=2147483648",
            "a=t,t=x",
            "a=t,o=y",
            "a=d,d=b",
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
        let endless = format!("G{}m=1", "m=1,".repeat(1000));
        for control in ["Gm=1", "Gm=10", "Gq=2,m=1", &endless] {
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
    }
}
