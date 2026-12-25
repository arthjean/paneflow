use super::rest::{room, sleeper, try_to_sleep};
use super::*;

const FIRST_AUTOMATIC_IMAGE: u32 = 2_147_483_647;
const FIRST_NAME_GIVEN: u32 = 0x8000_0000;
const MOST_LIVE_OBJECTS: usize = 4096 + 2048 + 2;
const MOST_NAMES: usize = 3 * 4096 + 2;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33).unwrap() % sides
    }

    fn is_lucky(&mut self, one_in: usize) -> bool {
        self.roll(one_in) == 0
    }

    fn pick<'a>(&mut self, choices: &[&'a str]) -> &'a str {
        choices[self.roll(choices.len())]
    }
}

struct Program {
    dice: Dice,
    most_images: usize,
    is_strange: bool,
}

impl Program {
    fn new(seed: u64) -> Self {
        Self {
            dice: Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            most_images: 6,
            is_strange: true,
        }
    }

    fn number(&mut self, value: u32) -> String {
        if !self.is_strange || !self.dice.is_lucky(12) {
            return value.to_string();
        }
        match self.dice.roll(9) {
            0 => format!("+{value}"),
            1 => format!("0_{value}"),
            2 => format!("000{value}"),
            3 => format!("0000000000{value}"),
            4 => format!("{value}_"),
            5 => "-0".into(),
            6 => String::new(),
            7 => self.dice.pick(&["a", "+", "_", "4294967296", "1x"]).into(),
            _ => format!("-{value}"),
        }
    }

    fn name(&mut self) -> u32 {
        let small = u32::try_from(self.dice.roll(8)).unwrap();
        match self.dice.roll(5) {
            0 | 1 => small % 3 + 1,
            2 | 3 => FIRST_NAME_GIVEN + small,
            _ => u32::MAX - small % 3,
        }
    }

    fn id(&mut self) -> u32 {
        let small = u32::try_from(self.dice.roll(6)).unwrap();
        match self.dice.roll(16) {
            0 | 1 => FIRST_AUTOMATIC_IMAGE - 2 + small,
            2 => u32::MAX - small,
            _ => u32::try_from(self.dice.roll(self.most_images) + 1).unwrap(),
        }
    }

    fn placeholders(&mut self) -> Vec<u8> {
        let id = self.id();
        let color = match self.dice.roll(3) {
            0 => format!("38;5;{}", id % 256),
            _ => format!("38;2;{};{};{}", id >> 16 & 255, id >> 8 & 255, id & 255),
        };
        let name = self.name();
        let underline = match self.dice.roll(3) {
            0 => format!(";58;5;{}", name % 256),
            1 => format!(";58:2::0:0:{}", name % 256),
            _ => String::new(),
        };
        let mut text = format!("\x1b[{color}{underline}m");
        for _ in 0..=self.dice.roll(4) {
            text.push('\u{10EEEE}');
            for _ in 0..self.dice.roll(4) {
                text.push_str(
                    self.dice
                        .pick(&["\u{305}", "\u{30d}", "\u{30e}", "\u{310}"]),
                );
            }
        }
        text.push_str(self.dice.pick(&["\x1b[m", "\x1b[39;59m", "\r\n\x1b[m"]));
        text.into_bytes()
    }

    fn image(&mut self) -> Vec<String> {
        let id = self.id();
        let number = if self.dice.is_lucky(12) {
            self.name()
        } else {
            u32::try_from(self.dice.roll(3) + 1).unwrap()
        };
        let id = format!("i={}", self.number(id));
        let number = format!("I={}", self.number(number));
        match self.dice.roll(16) {
            0..=8 => vec![id],
            9..=12 => vec![number],
            13 => vec![id, number],
            _ => Vec::new(),
        }
    }

    fn key(&mut self, one_in: usize, key: &str, values: &[&str]) -> Option<String> {
        self.dice
            .is_lucky(one_in)
            .then(|| format!("{key}={}", self.dice.pick(values)))
    }

    fn placement(&mut self, keys: &mut Vec<String>) {
        if self.dice.is_lucky(2) {
            let name = self.name();
            keys.push(format!("p={}", self.number(name)));
        }
        keys.push("C=1".into());
        keys.extend(self.key(6, "z", &["-1", "0", "2", "-", "2147483648"]));
        keys.extend(self.key(6, "U", &["1", "1", "0"]));
        keys.extend(self.key(8, "c", &["1", "2"]));
        keys.extend(self.key(8, "X", &["1"]));
        if self.dice.is_lucky(4) {
            keys.push(format!("P={}", self.id()));
            keys.extend(self.key(3, "H", &["1", "-1"]));
            if self.dice.is_lucky(2) {
                keys.push(format!("Q={}", self.name()));
            }
        }
    }

    fn pixels(&mut self, keys: &mut Vec<String>) -> String {
        if self.is_strange && self.dice.is_lucky(25) {
            return "!not base64".into();
        }
        let (width, height) = (self.dice.roll(2) + 1, self.dice.roll(2) + 1);
        let (format, channels) = match self.dice.roll(6) {
            0 => ("f=32", 4),
            1 => ("", 4),
            2 if self.is_strange && self.dice.is_lucky(8) => ("f=7", 3),
            _ => ("f=24", 3),
        };
        keys.extend((!format.is_empty()).then(|| format.into()));
        keys.push(format!("s={width}"));
        keys.push(format!("v={height}"));
        let short = usize::from(self.dice.is_lucky(20));
        let color = u8::try_from(self.dice.roll(256)).unwrap();
        base64_of(&vec![color; width * height * channels - short])
    }

    fn transmission(&mut self, action: &str) -> Vec<(Vec<String>, String)> {
        let mut keys = vec![format!("a={action}")];
        keys.extend(self.image());
        let payload = self.pixels(&mut keys);
        if action == "T" {
            self.placement(&mut keys);
        }
        if action == "f" {
            keys.extend(self.key(3, "r", &["1", "2", "3", "9"]));
            keys.extend(self.key(6, "c", &["1", "2"]));
        }
        if self.dice.is_lucky(24) {
            keys.push(self.dice.pick(&["t=f", "t=t", "o=z", "t=x"]).into());
            return vec![(keys, "!".into())];
        }
        if payload.len() < 8 || !self.dice.is_lucky(5) {
            return vec![(keys, payload)];
        }
        let (start, end) = payload.split_at(4);
        let repeated = self.dice.is_lucky(2);
        let mut last = if repeated {
            keys.clone()
        } else if action == "f" {
            vec!["a=f".into()]
        } else {
            Vec::new()
        };
        keys.push("m=1".into());
        last.push("m=0".into());
        let mut parts = vec![(keys, start.into())];
        while self.dice.is_lucky(3) {
            parts.push(self.command());
        }
        if !self.dice.is_lucky(6) {
            parts.push((last, end.into()));
        }
        parts
    }

    fn command(&mut self) -> (Vec<String>, String) {
        let action = self.dice.roll(8);
        let mut keys = match action {
            0..=2 => {
                let mut keys = vec!["a=p".into()];
                keys.extend(self.image());
                self.placement(&mut keys);
                keys
            }
            3 | 4 => {
                let what = self.dice.pick(&[
                    "a", "A", "i", "I", "i", "n", "N", "c", "f", "F", "p", "r", "R", "x", "z", "q",
                    "b",
                ]);
                let mut keys = vec!["a=d".into(), format!("d={what}")];
                keys.extend(self.image());
                keys.extend(self.key(2, "x", &["1", "2"]));
                keys.extend(self.key(2, "y", &["1", "3"]));
                keys.extend(self.key(3, "r", &["1", "2"]));
                if self.dice.is_lucky(2) {
                    keys.push(format!("p={}", self.name()));
                }
                keys
            }
            _ => {
                let letter = ["a", "c", "q"][action - 5];
                let mut keys = vec![format!("a={letter}")];
                keys.extend(self.image());
                keys.extend(self.key(2, "c", &["1", "2", "3"]));
                keys.extend(self.key(2, "r", &["1", "2", "3"]));
                keys.extend(self.key(2, "s", &["1", "3"]));
                keys.extend(self.key(2, "v", &["1", "2"]));
                if self.dice.is_lucky(3) {
                    keys.push(format!("p={}", self.name()));
                }
                keys
            }
        };
        keys.extend(self.key(9, "q", &["1", "2", "0"]));
        let payload = if action == 7 { "AAAA" } else { "" };
        (keys, payload.into())
    }

    fn written(&mut self, mut keys: Vec<String>, payload: &str) -> Vec<u8> {
        if self.is_strange && self.dice.is_lucky(12) {
            let strange = self.dice.pick(&[
                "k=5",
                "xy=1",
                "",
                "1=2",
                "1=x2",
                "a=84",
                "a=84,i=2",
                "\u{1}=3",
                "averylongkeyindeed",
                "i=1\n",
                "i=\u{e9}2",
                "D=99999999999999999999",
            ]);
            keys.insert(self.dice.roll(keys.len() + 1), strange.into());
        }
        if self.is_strange && self.dice.is_lucky(60) {
            keys.insert(0, vec!["k=1"; 700].join(","));
        }
        let mut control = keys.join(",");
        if !payload.is_empty() || self.dice.is_lucky(3) {
            control.push(';');
        }
        let mut command = [b"\x1b_G", control.as_bytes(), payload.as_bytes()].concat();
        let end: &[u8] = match self.dice.roll(if self.is_strange { 90 } else { 1 }) {
            1 => b"\x18",
            2 => b"\x9b1m",
            3 | 4 => b"\x9c",
            5 => b"\x9f\x1b\\",
            6 => b"\x1b[m",
            _ => b"\x1b\\",
        };
        command.extend_from_slice(end);
        command
    }

    fn turn(&mut self) -> Vec<u8> {
        if self.dice.is_lucky(12) {
            return self.placeholders();
        }
        let commands = match self.dice.roll(12) {
            0..=2 => self.transmission("T"),
            3 | 4 => self.transmission("t"),
            5 | 6 => self.transmission("f"),
            7..=10 => vec![self.command()],
            _ => {
                return self
                    .dice
                    .pick(&[
                        "\r\n",
                        "\x1b[2;3H",
                        "\x1b[5n",
                        "\x1b[2J",
                        "\x1b[H",
                        "\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n",
                        "\x1b[?1049h",
                        "\x1b[?1049l",
                        "\x1b[3J",
                        "\x1bc",
                        "text",
                    ])
                    .as_bytes()
                    .to_vec();
            }
        };
        commands
            .into_iter()
            .flat_map(|(keys, payload)| self.written(keys, &payload))
            .collect()
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Seen {
    id: u32,
    number: u32,
    size: (u32, u32),
    pixels: Vec<u8>,
    placements: Vec<SeenPlacement>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SeenPlacement {
    is_virtual: bool,
    source: (u32, u32, u32, u32),
    cells: (u32, u32),
    offset: (u32, u32),
    z: i32,
    viewport: Option<(i32, i32)>,
}

fn known_ids() -> impl Iterator<Item = u32> {
    (1..130)
        .chain(FIRST_AUTOMATIC_IMAGE - 2..FIRST_AUTOMATIC_IMAGE + 3000)
        .chain(u32::MAX - 5..=u32::MAX)
}

fn seen(terminal: &ghostty::DisplayTerminal) -> Vec<Seen> {
    let graphics = terminal.kitty_graphics().unwrap().unwrap();
    let mut images: BTreeMap<u32, Seen> = known_ids()
        .filter_map(|id| Some((id, graphics.image(id)?)))
        .map(|(id, image)| {
            let info = image.info().unwrap();
            let seen = Seen {
                id,
                number: info.number,
                size: (info.width, info.height),
                pixels: image.pixels().unwrap().unwrap().to_vec(),
                placements: Vec::new(),
            };
            (id, seen)
        })
        .collect();
    let mut cursor = graphics.placements().unwrap();
    while cursor.advance() {
        let found = cursor.read().unwrap();
        let image = graphics.image(found.image_id).unwrap();
        images
            .get_mut(&found.image_id)
            .expect("a known image")
            .placements
            .push(SeenPlacement {
                is_virtual: found.virtual_placement,
                source: (
                    found.source_x,
                    found.source_y,
                    found.source_width,
                    found.source_height,
                ),
                cells: (found.columns, found.rows),
                offset: (found.x_offset, found.y_offset),
                z: found.z,
                viewport: cursor.render_info(&image).unwrap().viewport,
            });
    }
    images
        .into_values()
        .map(|mut image| {
            image.placements.sort();
            image
        })
        .collect()
}

fn engine_alone(session: &Session) -> ghostty::DisplayTerminal {
    let size = window_size(session.cols, session.rows, session.cell).unwrap();
    let setup = session.rest.setup();
    let empty = setup.empty_terminal(size).unwrap();
    setup.prepare(empty, None).unwrap()
}

fn answers(terminal: &mut ghostty::DisplayTerminal) -> String {
    let answers = terminal.drain_events().into_iter().filter_map(|event| {
        if let ghostty::BackendEvent::WritePty(bytes) = event {
            Some(String::from_utf8(bytes).unwrap())
        } else {
            None
        }
    });
    answers.collect()
}

fn answered(replies: &Receiver<Vec<u8>>) -> String {
    let replies: Vec<u8> = replies.try_iter().flatten().collect();
    String::from_utf8(replies).unwrap()
}

fn compare_with_the_engine(seed: u64, turns: usize, sleeps: bool) -> usize {
    let (_home, room) = room();
    let mut slept = sleeper(&room);
    let mut alone = engine_alone(&slept);
    let mut program = Program::new(seed);
    let mut window = window_on(&slept.capture().unwrap());
    let mut from = slept.shared.stream.end_offset();
    let mut history: Vec<String> = Vec::new();
    let mut naps = 0;
    let mut placeholders = 0;
    for turn in 0..turns {
        if sleeps && program.dice.is_lucky(40) {
            naps += usize::from(try_to_sleep(&mut slept));
        }
        let output = program.turn();
        history.push(output.escape_ascii().to_string());
        let story = || history[history.len().saturating_sub(40)..].join("\n");
        let cut = program.dice.roll(output.len() + 1);
        slept.feed(&output[..cut]);
        slept.feed(&output[cut..]);
        alone.feed(&output).unwrap();
        let expected = answers(&mut alone);
        assert_eq!(
            answered(&slept.replies),
            expected,
            "seed {seed}, turn {turn}\n{}",
            story()
        );
        let shown = seen(slept.terminal.as_ref().unwrap());
        assert_eq!(shown, seen(&alone), "seed {seed}, turn {turn}\n{}", story());
        if turn % 20 > 0 && turn + 1 < turns {
            continue;
        }
        assert_ledgers_are_bounded(&slept, &format!("seed {seed}, turn {turn}"));
        window.feed(&streamed(&slept, from)).unwrap();
        from = slept.shared.stream.end_offset();
        assert_eq!(seen(&window), shown, "window, seed {seed}, turn {turn}");
        let expected = alone.snapshot().unwrap().cells;
        let cells = slept.terminal.as_mut().unwrap().snapshot().unwrap().cells;
        assert_eq!(cells, expected, "cells, seed {seed}, turn {turn}");
        let cells = window.snapshot().unwrap().cells;
        assert_eq!(
            cells, expected,
            "cells of the window, seed {seed}, turn {turn}"
        );
        placeholders += expected
            .iter()
            .filter(|cell| format!("{cell:?}").contains("10eeee"))
            .count();
        if program.dice.is_lucky(6) {
            window = window_on(&slept.capture().unwrap());
        }
    }
    assert!(placeholders > 0, "seed {seed}");
    naps
}

#[test]
fn every_command_gets_the_answer_the_engine_alone_gives() {
    for seed in 1..=60 {
        compare_with_the_engine(seed, 600, false);
    }
}

#[test]
fn a_sleep_between_two_commands_changes_no_answer_and_no_image() {
    let naps: usize = (1001..=1030)
        .chain([10_411])
        .map(|seed| compare_with_the_engine(seed, 400, true))
        .sum();
    assert!(naps > 100, "{naps}");
}

fn assert_ledgers_are_bounded(session: &Session, what: &str) {
    for (name, size) in session.images.ledger_sizes() {
        let most = if name == "names" {
            MOST_NAMES
        } else {
            MOST_LIVE_OBJECTS
        };
        assert!(size <= most, "{what}: {size} {name}");
    }
}

fn live_objects(terminal: &ghostty::DisplayTerminal) -> usize {
    let graphics = terminal.kitty_graphics().unwrap().unwrap();
    let ids = (1..=20_000)
        .chain(FIRST_AUTOMATIC_IMAGE - 2..FIRST_AUTOMATIC_IMAGE + 60_000)
        .chain(u32::MAX - 5..=u32::MAX);
    let images: Vec<_> = ids
        .filter_map(|id| graphics.image(id))
        .map(|image| image.info().unwrap())
        .collect();
    let usage = terminal.memory_usage().unwrap();
    let stored = if terminal.shows_alternate_screen().unwrap() {
        usage.alternate_image_bytes
    } else {
        usage.primary_image_bytes
    };
    let still: usize = images.iter().map(|image| image.len).sum();
    let largest = images
        .iter()
        .map(|image| image.width as usize * image.height as usize * 4)
        .max()
        .unwrap_or(1);
    let frames = (usize::try_from(stored).unwrap() - still).div_ceil(largest);
    images.len() + count_of_objects(terminal) + frames
}

#[test]
fn no_mix_of_commands_keeps_more_objects_than_the_limit() {
    let tiny = |control: &str| image_command(&format!("{control},f=24,s=1,v=1,q=2"), &[0; 3]);
    let numbered = [tiny("a=t,I=4"), tiny("a=f,i=1")].concat();
    let in_two_parts = [
        b"\x1b_Ga=T,C=1,f=24,s=2,v=1,q=2,m=1;AAAA\x1b\\".to_vec(),
        b"\x1b_Ga=p,i=1,C=1,q=2\x1b\\".to_vec(),
        b"\x1b_Gm=0;AAAA\x1b\\".to_vec(),
    ]
    .concat();
    let refused = [
        tiny("a=t,i=1"),
        b"\x1b_Ga=t,s=1,v=1,f=24,m=1;!\x1b\\".to_vec(),
        tiny("a=t"),
    ]
    .concat();
    let mut session = status_session();
    for (name, round) in [
        ("numbered, then a frame", numbered),
        ("in two parts", in_two_parts),
        ("after a refused start", refused),
    ] {
        session = status_session();
        for turn in 0..16 {
            receive(&mut session.0, round.repeat(500));
            let live = live_objects(session.0.terminal.as_ref().unwrap());
            assert!(live <= MOST_LIVE_OBJECTS, "{name}, turn {turn}: {live}");
            assert_ledgers_are_bounded(&session.0, &format!("turn {turn}"));
        }
    }
    drop(session);
    for seed in 1..=6 {
        let (mut session, _messages, replies) = status_session();
        let mut program = Program::new(seed);
        program.most_images = 6000;
        program.is_strange = seed % 2 == 0;
        let mut most = 0;
        for turn in 0..12 {
            let output: Vec<u8> = (0..1500)
                .flat_map(|_| {
                    let action = ["T", "T", "t", "f"][program.dice.roll(4)];
                    let commands = program.transmission(action);
                    commands
                        .into_iter()
                        .flat_map(|(keys, payload)| program.written(keys, &payload))
                        .collect::<Vec<_>>()
                })
                .collect();
            receive(&mut session, output);
            replies.try_iter().for_each(drop);
            let live = live_objects(session.terminal.as_ref().unwrap());
            assert!(
                live <= MOST_LIVE_OBJECTS,
                "seed {seed}, turn {turn}: {live}"
            );
            assert_ledgers_are_bounded(&session, &format!("seed {seed}, turn {turn}"));
            most = most.max(live);
        }
        assert!(most > 3000, "seed {seed}: {most}");
    }
}

#[test]
fn a_program_that_picks_the_names_given_here_keeps_every_placement() {
    let (mut session, _messages, replies) = status_session();
    session.feed(&image_command("a=t,f=24,s=1,v=1,i=1,q=2", &[0; 3]));
    let place = |keys: &str| format!("\x1b_Ga=p,i=1,C=1{keys}\x1b\\").into_bytes();
    let names: Vec<u32> = (0..50).map(|n| FIRST_NAME_GIVEN + n).collect();
    for name in &names {
        session.feed(&place(""));
        session.feed(&place(&format!(",p={name}")));
        session.feed(&place(&format!(",p={name}")));
        assert_eq!(
            answered(&replies),
            format!(
                "\x1b_Gi=1;OK\x1b\\{0}{0}",
                format_args!("\x1b_Gi=1,p={name};OK\x1b\\")
            ),
        );
    }
    assert_eq!(count_of_objects(session.terminal.as_ref().unwrap()), 100);
    for name in &names {
        session.feed(format!("\x1b_Ga=d,d=i,i=1,p={name}\x1b\\").as_bytes());
    }
    assert_eq!(count_of_objects(session.terminal.as_ref().unwrap()), 50);
    for name in &names {
        session.feed(&place(&format!(",P=1,Q={name}")));
    }
    let absent = "\x1b_Gi=1;ENOPARENT: parent placement not found\x1b\\";
    assert_eq!(answered(&replies), absent.repeat(50));
}

#[test]
fn the_limit_holds_across_a_sleep_and_for_a_restored_terminal() {
    let tiny = |control: &str| image_command(&format!("{control},f=24,s=1,v=1,q=2"), &[0; 3]);
    let round = [tiny("a=T,C=1"), tiny("a=t,I=4"), tiny("a=f,i=2")].concat();
    let (_home, room) = room();
    let mut slept = sleeper(&room);
    let mut naps = 0;
    for turn in 0..12 {
        naps += usize::from(try_to_sleep(&mut slept));
        receive(&mut slept, round.repeat(400));
        let live = live_objects(slept.terminal.as_ref().unwrap());
        assert!(live <= MOST_LIVE_OBJECTS, "turn {turn}: {live}");
        assert_ledgers_are_bounded(&slept, &format!("turn {turn}"));
    }
    assert!(naps > 8, "{naps}");
    let (mut restored, _messages, _replies) = status_session();
    restored.terminal = Some(window_on(&slept.capture().unwrap()));
    for turn in 0..6 {
        receive(&mut restored, round.repeat(400));
        let live = live_objects(restored.terminal.as_ref().unwrap());
        assert!(live <= MOST_LIVE_OBJECTS, "restored, turn {turn}: {live}");
        assert_ledgers_are_bounded(&restored, &format!("turn {turn}"));
    }
}

type Round<'a> = &'a dyn Fn(u32) -> Vec<u8>;

#[test]
fn the_ledger_forgets_what_no_longer_lives() {
    let tiny = |control: &str| image_command(&format!("{control},f=24,s=1,v=1,q=2"), &[0; 3]);
    let command = |control: String| format!("\x1b_G{control},q=2\x1b\\").into_bytes();
    let rounds: [(&str, Round<'_>); 5] = [
        ("numbers", &|n| {
            let sent = tiny(&format!("a=t,I={n}"));
            [sent, command(format!("a=d,d=N,I={n}"))].concat()
        }),
        ("ids", &|n| {
            let sent = tiny(&format!("a=T,C=1,i={n},p={n}"));
            [sent, command(format!("a=d,d=I,i={n}"))].concat()
        }),
        ("names of nothing", &|n| {
            let name = FIRST_NAME_GIVEN + n;
            command(format!("a=p,i=9,p={name},P=9,Q={}", u32::MAX - n))
        }),
        ("names given here", &|n| {
            let sent = tiny("a=T,C=1,i=1");
            [sent, command(format!("a=p,i=1,p={}", FIRST_NAME_GIVEN + n))].concat()
        }),
        ("parents", &|n| {
            let parent = tiny(&format!("a=T,C=1,i={n},p=1"));
            let child = tiny(&format!("a=T,C=1,i={},P={n}", n + 1));
            [parent, child, command(format!("a=d,d=I,i={n}"))].concat()
        }),
    ];
    for (name, round) in rounds {
        let (mut session, _messages, _replies) = status_session();
        for turn in 0..16 {
            let output = (1..=1000).flat_map(|n| round(turn * 1000 + n)).collect();
            receive(&mut session, output);
            assert_ledgers_are_bounded(&session, &format!("{name}, turn {turn}"));
        }
    }
}
