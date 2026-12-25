use std::collections::HashSet;
use std::collections::hash_map::{Entry, HashMap};

use paneflow_terminal_ghostty::{BackendEvent, DisplayTerminal, KittyGraphics};

use crate::image_control::Control;
use crate::image_names::PlacementNames;
use crate::image_relay::{ESCAPE, FORGET_UNFINISHED_UPLOAD, NEXT_COMMAND, STRING_TERMINATOR};

pub(crate) const MOST_IMAGE_OBJECTS: usize = 4096;
const COUNT_AGAIN_AFTER: usize = 1024;
const COUNT_AGAIN_DURING_AN_UPLOAD_AFTER: usize = 2048;
const MOST_NAMES: usize = 3 * MOST_IMAGE_OBJECTS;
const FIRST_AUTOMATIC_IMAGE: u32 = 2_147_483_647;
pub(crate) const DELETE_EVERY_IMAGE: &[u8] = b"Ga=d,d=R,x=1,y=4294967295,q=2";
const START: &[u8] = b"\x1b_G";
const END: &[u8] = b"\x1b\\";

const IS_AN_UPLOAD_IN_PROGRESS: &[u8] = b"_Gf=7,I=1,m=1\x1b\\\x1b";

#[derive(Clone, Copy, Default)]
struct Upload {
    image: u32,
    name: u32,
    parent: u32,
    number: u32,
    is_nameless: bool,
    is_a_frame: bool,
    displays: bool,
    may_continue: bool,
    placement: Control,
}

#[derive(Clone, Copy)]
enum Step {
    Start(Upload),
    Continue(Upload),
    Place { image: u32, name: u32, parent: u32 },
    Other,
}

struct Current {
    step: Step,
    number: u32,
    answers_with_an_id: bool,
    generation: u64,
}

pub(crate) struct ImageLedger {
    objects: usize,
    images: HashSet<u32>,
    ages: HashMap<(u32, u32), u64>,
    parents: HashSet<u32>,
    now: u64,
    names: PlacementNames,
    upload: Option<Upload>,
    correction: Vec<u8>,
    newest: HashMap<u32, u32>,
    current: Option<Current>,
    next_automatic: u32,
    knows_the_screen: bool,
}

impl Default for ImageLedger {
    fn default() -> Self {
        Self {
            objects: 0,
            images: HashSet::new(),
            ages: HashMap::new(),
            parents: HashSet::new(),
            now: 0,
            names: PlacementNames::default(),
            upload: None,
            correction: Vec::new(),
            newest: HashMap::new(),
            current: None,
            next_automatic: FIRST_AUTOMATIC_IMAGE,
            knows_the_screen: false,
        }
    }
}

struct LiveImage {
    id: u32,
    number: u32,
    stored_bytes: usize,
    frame_bytes: usize,
    frames: usize,
    placements: usize,
    is_visible: bool,
    age: u64,
    last_used: u64,
}

struct LivePlacement {
    image: u32,
    name: u32,
    is_visible: bool,
    age: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Excess {
    Frames(u32),
    Placement(u32, u32),
    Image(u32),
}

impl ImageLedger {
    pub(crate) fn of_an_empty_screen() -> Self {
        Self {
            knows_the_screen: true,
            ..Self::default()
        }
    }

    pub(crate) fn objects(&self) -> usize {
        self.objects
    }

    #[cfg(test)]
    pub(crate) fn sizes(&self) -> [(&'static str, usize); 6] {
        [
            ("images", self.images.len()),
            ("ages", self.ages.len()),
            ("parents", self.parents.len()),
            ("newest", self.newest.len()),
            ("correction", self.correction.len()),
            ("names", self.names.len()),
        ]
    }

    pub(crate) fn everything_was_deleted(&mut self) {
        *self = Self {
            next_automatic: self.next_automatic,
            ..Self::of_an_empty_screen()
        };
    }

    pub(crate) fn upload_ended(&mut self) {
        self.upload = None;
    }

    pub(crate) fn get_to_know(&mut self, terminal: &mut DisplayTerminal) {
        if std::mem::replace(&mut self.knows_the_screen, true) {
            return;
        }
        self.upload = is_uploading(b"\x1b", b"\x1b_", terminal).then(|| Upload {
            displays: true,
            ..Upload::default()
        });
        let Some(graphics) = terminal.kitty_graphics().ok().flatten() else {
            return;
        };
        if graphics.generation().unwrap_or(0) == 0 {
            return;
        }
        let most = u32::try_from(MOST_IMAGE_OBJECTS).unwrap_or(u32::MAX);
        let likely = (1..=most).chain(FIRST_AUTOMATIC_IMAGE..=FIRST_AUTOMATIC_IMAGE + most);
        self.images
            .extend(likely.filter(|id| graphics.image(*id).is_some()));
        self.objects = self.images.len();
        let Ok(mut placements) = graphics.placements() else {
            return;
        };
        while placements.advance() {
            let Ok(placement) = placements.read() else {
                return;
            };
            self.objects += 1 + usize::from(self.images.insert(placement.image_id));
            self.names.chosen_by_the_program(placement.placement_id);
        }
    }

    pub(crate) fn command_to_run_before(
        &mut self,
        control: &Control,
        will_run: bool,
        graphics: &KittyGraphics<'_>,
    ) -> Option<Vec<u8>> {
        if self.continues_an_upload(control) {
            return None;
        }
        let deletes_the_newest = control.action() == b'd'
            && matches!(control.selection(), b'n' | b'N' | b'f' | b'F')
            && !control.names_an_image_twice();
        if deletes_the_newest && will_run && self.upload.take().is_some() {
            return Some([FORGET_UNFINISHED_UPLOAD, NEXT_COMMAND].concat());
        }
        let parent = parent_without_a_name(control)?;
        (self.names.len() > 0 && placements_of(parent, graphics).len() > 1).then(|| {
            let absent = self.names.unused();
            let control = format!("Ga=p,i={parent},P={parent},Q={absent},q=2");
            [control.as_bytes(), NEXT_COMMAND].concat()
        })
    }

    fn continues_an_upload(&self, control: &Control) -> bool {
        self.upload.is_some()
            && control.transmits()
            && control.is_direct()
            && !control.names_an_image_twice()
    }

    pub(crate) fn prepare(
        &mut self,
        mut control: Control,
        graphics: &KittyGraphics<'_>,
    ) -> Control {
        let generation = graphics.generation().unwrap_or(0);
        if let Some(upload) = self.upload
            && self.continues_an_upload(&control)
        {
            self.current = Some(Current {
                step: Step::Continue(upload),
                number: upload.number,
                answers_with_an_id: true,
                generation,
            });
            return control;
        }
        for key in *b"pQ" {
            let name = control.number(key);
            if name > 0 {
                control.set(key, self.names.chosen_by_the_program(name));
            }
        }
        if let Some(parent) = parent_without_a_name(&control)
            && let Some(name) = self.first_placement_of(parent, graphics)
        {
            control.set(b'Q', name);
        }
        let mut number = 0;
        let step = if control.names_an_image_twice() {
            Step::Other
        } else {
            number = self.name_the_newest_image(&mut control, graphics);
            match control.action() {
                b't' | b'T' | b'f' => self.transmit(&mut control, number, graphics),
                b'p' => self.place(&mut control),
                _ => Step::Other,
            }
        };
        self.current = Some(Current {
            step,
            number,
            answers_with_an_id: control.action() != b'a',
            generation,
        });
        control
    }

    fn name_the_newest_image(
        &mut self,
        control: &mut Control,
        graphics: &KittyGraphics<'_>,
    ) -> u32 {
        let deletes = control.action() == b'd';
        let names_one = match control.action() {
            b'p' => control.number(b'U') == 0 || control.number(b'P') == 0,
            b'f' | b'a' | b'c' => true,
            b'd' => match control.selection() {
                b'n' | b'N' => true,
                b'f' | b'F' => control.number(b'I') > 0,
                _ => false,
            },
            _ => false,
        };
        let number = control.number(b'I');
        if !names_one || (number == 0 && !deletes) {
            return 0;
        }
        let Some(image) = self.newest_image(number, deletes, graphics) else {
            return 0;
        };
        match control.selection() {
            b'n' if deletes => control.set(b'd', u32::from(b'i')),
            b'N' if deletes => control.set(b'd', u32::from(b'I')),
            _ => {}
        }
        control.set(b'i', image);
        control.remove(b'I');
        number
    }

    fn newest_image(
        &mut self,
        number: u32,
        abandons_an_upload: bool,
        graphics: &KittyGraphics<'_>,
    ) -> Option<u32> {
        let abandoned = self
            .upload
            .filter(|upload| abandons_an_upload && !upload.is_a_frame)
            .map(|upload| upload.image);
        let has_the_number = |id: &u32| {
            Some(*id) != abandoned
                && graphics
                    .image(*id)
                    .and_then(|image| image.info().ok())
                    .is_some_and(|info| info.number == number)
        };
        let newest = *self.newest.get(&number)?;
        if has_the_number(&newest) {
            return Some(newest);
        }
        let age = |id: &u32| self.ages.get(&(*id, 0)).copied().unwrap_or(0);
        let next = self
            .images
            .iter()
            .filter(|id| age(id) > 0 && has_the_number(id))
            .max_by_key(|id| age(id))
            .copied();
        match next {
            Some(next) => self.newest.insert(number, next),
            None => self.newest.remove(&number),
        };
        next
    }

    fn place(&mut self, control: &mut Control) -> Step {
        let image = control.number(b'i');
        if control.number(b'p') == 0 && (image > 0 || control.number(b'I') > 0) {
            control.set(b'p', self.names.give());
        }
        Step::Place {
            image,
            name: control.number(b'p'),
            parent: control.number(b'P'),
        }
    }

    fn transmit(
        &mut self,
        control: &mut Control,
        number: u32,
        graphics: &KittyGraphics<'_>,
    ) -> Step {
        let displays = control.action() == b'T';
        let mut image = control.number(b'i');
        let is_a_frame = control.action() == b'f';
        let is_nameless = !is_a_frame && image == 0 && control.number(b'I') == 0;
        if is_nameless {
            image = first_free(self.next_automatic, graphics);
            control.set(b'i', image);
            control.remove(b'q');
        } else if !is_a_frame && image == 0 {
            image = first_free(1, graphics);
        }
        if displays && control.number(b'p') == 0 {
            control.set(b'p', self.names.give());
        }
        Step::Start(Upload {
            image,
            name: if displays { control.number(b'p') } else { 0 },
            parent: if displays { control.number(b'P') } else { 0 },
            number,
            is_nameless,
            is_a_frame,
            displays,
            may_continue: control.continues(),
            placement: *control,
        })
    }

    pub(crate) fn settle(&mut self, terminal: &mut DisplayTerminal, end: u8) -> bool {
        let Some(current) = self.current.take() else {
            return self.upload.is_some();
        };
        if !matches!(end, ESCAPE | STRING_TERMINATOR) {
            return self.upload.is_some();
        }
        let in_progress = match current.step {
            Step::Start(upload) => upload.may_continue,
            _ => self.upload.is_some(),
        } && match end {
            ESCAPE => is_uploading(b"", b"", terminal),
            _ => is_uploading(b"\x1b", b"\\", terminal),
        };
        let Some(graphics) = terminal.kitty_graphics().ok().flatten() else {
            return in_progress;
        };
        let has_changed = graphics.generation().unwrap_or(0) != current.generation;
        match current.step {
            Step::Start(upload) if in_progress => {
                if upload.is_nameless {
                    self.next_automatic = upload.image.wrapping_add(1);
                }
                self.upload = Some(upload);
            }
            Step::Start(upload) | Step::Continue(upload) if has_changed && !in_progress => {
                self.note(upload, &graphics);
                self.correct_the_parent(&upload, &graphics, end);
            }
            Step::Place {
                image,
                name,
                parent,
            } if has_changed => {
                self.now += 1;
                self.objects += 1;
                self.ages.insert((image, name), self.now);
                self.parents.extend((parent > 0).then_some(parent));
            }
            _ => {}
        }
        if !in_progress {
            self.upload = None;
        }
        in_progress
    }

    pub(crate) fn take_correction(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.correction)
    }

    fn correct_the_parent(&mut self, sent: &Upload, graphics: &KittyGraphics<'_>, end: u8) {
        if sent.parent == 0 || sent.placement.number(b'Q') > 0 {
            return;
        }
        let itself = (sent.image, sent.name);
        let is_placed = placements_of(sent.image, graphics).contains(&sent.name);
        let mut others = placements_of(sent.parent, graphics);
        others.retain(|name| (sent.parent, *name) != itself);
        if !is_placed || others.len() < 2 {
            return;
        }
        let Some(parent) = self.first_known(others) else {
            return;
        };
        let mut control = sent.placement;
        b"tfsvSOomI".iter().for_each(|key| control.remove(*key));
        control.set(b'a', u32::from(b'p'));
        control.set(b'i', sent.image);
        control.set(b'Q', parent);
        control.set(b'q', 2);
        let command = control.encode();
        self.correction = match end {
            ESCAPE => [b"_", command.as_slice(), END, b"\x1b"].concat(),
            _ => [b"\x1b_", command.as_slice(), END].concat(),
        };
    }

    fn note(&mut self, sent: Upload, graphics: &KittyGraphics<'_>) {
        self.now += 1;
        self.objects += 1 + usize::from(sent.displays);
        self.parents
            .extend((sent.parent > 0).then_some(sent.parent));
        if sent.is_nameless {
            self.next_automatic = sent.image.wrapping_add(1);
        }
        if sent.is_a_frame {
            return;
        }
        let Some(info) = graphics
            .image(sent.image)
            .and_then(|image| image.info().ok())
        else {
            return;
        };
        self.images.insert(sent.image);
        self.ages.insert((sent.image, 0), self.now);
        if sent.displays {
            self.ages.insert((sent.image, sent.name), self.now);
        }
        self.newest.insert(info.number, sent.image);
    }

    pub(crate) fn reply(&mut self, reply: Vec<u8>) -> Vec<u8> {
        if find(&reply, START).is_none() {
            return reply;
        }
        let mut kept = Vec::with_capacity(reply.len());
        let mut rest = reply.as_slice();
        while let Some(start) = find(rest, START) {
            let (before, answer) = rest.split_at(start);
            kept.extend_from_slice(before);
            let length = find(answer, END).map_or(answer.len(), |end| end + END.len());
            let (answer, after) = answer.split_at(length);
            kept.extend(self.answer(answer));
            rest = after;
        }
        kept.extend_from_slice(rest);
        kept
    }

    fn answer(&mut self, answer: &[u8]) -> Vec<u8> {
        let content = &answer[START.len()..];
        let Some(separator) = content.iter().position(|byte| *byte == b';') else {
            return answer.to_vec();
        };
        let (identity, message) = content.split_at(separator);
        let current = self.current.as_ref();
        if let Some(Step::Start(upload) | Step::Continue(upload)) =
            current.map(|current| current.step)
            && upload.is_nameless
        {
            if find(message, b"unsupported").is_none() {
                self.next_automatic = upload.image.wrapping_add(1);
            }
            return Vec::new();
        }
        let number = current.map_or(0, |current| current.number);
        let shows_the_id = number == 0 || current.is_some_and(|current| current.answers_with_an_id);
        let mut pairs = Vec::new();
        for pair in identity.split(|byte| *byte == b',') {
            let value = pair
                .get(2..)
                .and_then(|digits| std::str::from_utf8(digits).ok())
                .and_then(|digits| digits.parse::<u32>().ok());
            match (pair.first(), value) {
                (Some(b'i'), Some(_)) => {
                    pairs.extend(shows_the_id.then(|| pair.to_vec()));
                    pairs.extend((number > 0).then(|| format!("I={number}").into_bytes()));
                }
                (Some(b'p'), Some(name)) => {
                    if let Some(name) = self.names.as_the_program_knows_it(name) {
                        pairs.push(format!("p={name}").into_bytes());
                    }
                }
                _ => pairs.push(pair.to_vec()),
            }
        }
        [START, &pairs.join(&b','), message].concat()
    }

    fn first_placement_of(&self, image: u32, graphics: &KittyGraphics<'_>) -> Option<u32> {
        let names = placements_of(image, graphics);
        if names.len() < 2 {
            return None;
        }
        self.first_known(names)
    }

    fn first_known(&self, names: Vec<u32>) -> Option<u32> {
        names.into_iter().min_by_key(|name| {
            let known = self.names.as_the_program_knows_it(*name);
            (known.is_none(), known.unwrap_or(*name))
        })
    }

    pub(crate) fn is_due(&self) -> bool {
        let slack = if self.upload.is_some() {
            COUNT_AGAIN_DURING_AN_UPLOAD_AFTER
        } else {
            COUNT_AGAIN_AFTER
        };
        self.objects >= MOST_IMAGE_OBJECTS + slack || self.names.len() >= MOST_NAMES
    }

    pub(crate) fn count_again(&mut self, terminal: &mut DisplayTerminal) -> Vec<u8> {
        let Some((images, placements)) = self.live_objects(terminal) else {
            self.everything_was_deleted();
            return [DELETE_EVERY_IMAGE, NEXT_COMMAND].concat();
        };
        let frames: usize = images.values().map(|image| image.frames).sum();
        self.objects = images.len() + placements.len() + frames;
        self.images = images.keys().copied().collect();
        self.parents.retain(|id| images.contains_key(id));
        let mut by_age: Vec<&LiveImage> = images.values().filter(|image| image.age > 0).collect();
        by_age.sort_unstable_by_key(|image| image.age);
        self.newest = by_age
            .into_iter()
            .map(|image| (image.number, image.id))
            .collect();
        let used: HashSet<u32> = placements
            .iter()
            .map(|placement| placement.name)
            .chain(self.upload.map(|upload| upload.name))
            .collect();
        self.names.keep(|name| used.contains(&name));
        self.ages = images
            .values()
            .map(|image| ((image.id, 0), image.age))
            .chain(
                placements
                    .iter()
                    .filter(|placement| placement.name > 0)
                    .map(|placement| ((placement.image, placement.name), placement.age)),
            )
            .collect();
        let deletions = self.delete_the_excess(&images, &placements);
        if !deletions.is_empty() {
            self.upload_ended();
        }
        deletions
    }

    fn live_objects(
        &mut self,
        terminal: &mut DisplayTerminal,
    ) -> Option<(HashMap<u32, LiveImage>, Vec<LivePlacement>)> {
        let usage = terminal.memory_usage().ok()?;
        let stored = if terminal.shows_alternate_screen().ok()? {
            usage.alternate_image_bytes
        } else {
            usage.primary_image_bytes
        };
        let (mut images, placements) = {
            let graphics = terminal.kitty_graphics().ok().flatten()?;
            let mut images = self.live_images(&graphics)?;
            let placements = self.live_placements(&graphics, &mut images)?;
            (images, placements)
        };
        let still: usize = images.values().map(|image| image.stored_bytes).sum();
        let mut in_frames = usize::try_from(stored).ok()?.saturating_sub(still);
        for image in images.values_mut() {
            let most = in_frames / image.frame_bytes;
            if most > 0 {
                image.frames = frames_of(image.id, most, terminal)?;
                in_frames = in_frames.saturating_sub(image.frames * image.frame_bytes);
            }
        }
        Some((images, placements))
    }

    fn live_images(&self, graphics: &KittyGraphics<'_>) -> Option<HashMap<u32, LiveImage>> {
        self.images
            .iter()
            .filter(|id| graphics.image(**id).is_some())
            .map(|id| Some((*id, self.live_image(*id, graphics)?)))
            .collect()
    }

    fn live_image(&self, id: u32, graphics: &KittyGraphics<'_>) -> Option<LiveImage> {
        let info = graphics.image(id)?.info().ok()?;
        let age = self.ages.get(&(id, 0)).copied().unwrap_or(0);
        Some(LiveImage {
            id,
            number: info.number,
            stored_bytes: info.len,
            frame_bytes: (info.width as usize * info.height as usize * 4).max(1),
            frames: 0,
            placements: 0,
            is_visible: false,
            age,
            last_used: age,
        })
    }

    fn live_placements(
        &self,
        graphics: &KittyGraphics<'_>,
        images: &mut HashMap<u32, LiveImage>,
    ) -> Option<Vec<LivePlacement>> {
        let mut cursor = graphics.placements().ok()?;
        let mut placements = Vec::new();
        while cursor.advance() {
            let found = cursor.read().ok()?;
            let handle = graphics.image(found.image_id)?;
            let image = match images.entry(found.image_id) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(unknown) => {
                    unknown.insert(self.live_image(found.image_id, graphics)?)
                }
            };
            let is_visible = found.virtual_placement
                || self.parents.contains(&image.id)
                || cursor.render_info(&handle).ok()?.viewport.is_some();
            let age = [image.id, 0]
                .iter()
                .find_map(|id| self.ages.get(&(*id, found.placement_id)))
                .filter(|_| found.placement_id > 0)
                .copied()
                .unwrap_or(image.age);
            image.placements += 1;
            image.is_visible |= is_visible;
            image.last_used = image.last_used.max(age);
            placements.push(LivePlacement {
                image: image.id,
                name: found.placement_id,
                is_visible,
                age,
            });
        }
        Some(placements)
    }

    fn delete_the_excess(
        &mut self,
        images: &HashMap<u32, LiveImage>,
        placements: &[LivePlacement],
    ) -> Vec<u8> {
        if self.objects <= MOST_IMAGE_OBJECTS {
            return Vec::new();
        }
        let came_with_its_image = |placement: &LivePlacement| {
            images
                .get(&placement.image)
                .is_some_and(|image| image.age == placement.age)
        };
        let mut order: Vec<(bool, u64, Excess)> = placements
            .iter()
            .filter(|placement| placement.name > 0 && !came_with_its_image(placement))
            .map(|placement| {
                let excess = Excess::Placement(placement.image, placement.name);
                (placement.is_visible, placement.age, excess)
            })
            .collect();
        for image in images.values() {
            order.push((image.is_visible, image.last_used, Excess::Image(image.id)));
            if image.is_visible && image.frames > 0 {
                order.push((true, image.age, Excess::Frames(image.id)));
            }
        }
        order.sort_unstable();
        let mut left: HashMap<u32, (usize, usize)> = images
            .values()
            .map(|image| (image.id, (image.placements, image.frames)))
            .collect();
        let mut commands = Vec::new();
        for (_, _, excess) in order {
            let extra = self.objects.saturating_sub(MOST_IMAGE_OBJECTS);
            if extra == 0 {
                break;
            }
            match excess {
                Excess::Frames(id) => {
                    let frames = left.entry(id).or_default();
                    let deleted = frames.1.min(extra);
                    frames.1 -= deleted;
                    self.objects -= deleted;
                    let deletion = deletion(&format!("d=f,i={id},r=2"));
                    commands.extend(deletion.repeat(deleted));
                }
                Excess::Placement(id, name) => {
                    left.entry(id).or_default().0 -= 1;
                    self.objects -= 1;
                    commands.extend(deletion(&format!("d=i,i={id},p={name}")));
                }
                Excess::Image(id) => {
                    let (placements, frames) = left.remove(&id).unwrap_or_default();
                    self.objects = self.objects.saturating_sub(1 + placements + frames);
                    commands.extend(deletion(&format!("d=I,i={id}")));
                }
            }
        }
        commands
    }
}

fn parent_without_a_name(control: &Control) -> Option<u32> {
    let parent = control.number(b'P');
    let places_beside_it = control.action() == b'p' && parent > 0 && control.number(b'Q') == 0;
    places_beside_it.then_some(parent)
}

fn placements_of(image: u32, graphics: &KittyGraphics<'_>) -> Vec<u32> {
    let mut names = Vec::new();
    if graphics.image(image).is_none() {
        return names;
    }
    let Ok(mut placements) = graphics.placements() else {
        return names;
    };
    while placements.advance() {
        if let Ok(placement) = placements.read()
            && placement.image_id == image
            && placement.placement_id > 0
        {
            names.push(placement.placement_id);
        }
    }
    names
}

fn first_free(from: u32, graphics: &KittyGraphics<'_>) -> u32 {
    let mut id = from;
    while id == 0 || graphics.image(id).is_some() {
        id = id.wrapping_add(1);
    }
    id
}

fn frames_of(image: u32, most: usize, terminal: &mut DisplayTerminal) -> Option<usize> {
    let mut has_frame = |number: usize| -> Option<bool> {
        let question = format!("Ga=c,i={image},r={number},c={number}");
        terminal
            .feed(&[question.as_bytes(), NEXT_COMMAND].concat())
            .ok()?;
        let answers = terminal.drain_events();
        Some(answers.iter().any(
            |event| matches!(event, BackendEvent::WritePty(answer) if find(answer, b"overlap").is_some()),
        ))
    };
    let (mut present, mut absent) = (1, most + 2);
    let mut next = 2;
    while present + 1 < absent {
        if has_frame(next)? {
            present = next;
        } else {
            absent = next;
        }
        next = (present * 2).min(present.midpoint(absent)).max(present + 1);
    }
    Some(present - 1)
}

fn is_uploading(before: &[u8], after: &[u8], terminal: &mut DisplayTerminal) -> bool {
    let question = [before, IS_AN_UPLOAD_IN_PROGRESS, after].concat();
    terminal.feed(&question).is_ok() && terminal.drain_events().is_empty()
}

fn find(bytes: &[u8], wanted: &[u8]) -> Option<usize> {
    bytes.windows(wanted.len()).position(|part| part == wanted)
}

fn deletion(selection: &str) -> Vec<u8> {
    [b"Ga=d,", selection.as_bytes(), b",q=2", NEXT_COMMAND].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_names_a_placement_as_the_program_does() {
        let mut ledger = ImageLedger::default();
        let given = ledger.names.give();
        let alias = ledger.names.chosen_by_the_program(given);
        assert_ne!(alias, given);
        let free = ledger.names.chosen_by_the_program(u32::MAX);
        assert_eq!(free, u32::MAX);
        for (reply, expected) in [
            (
                format!("\x1b_Gi=1,p={given};OK\x1b\\"),
                "\x1b_Gi=1;OK\x1b\\".into(),
            ),
            (
                format!("\x1b_Gi=1,p={alias},r=2;OK\x1b\\"),
                format!("\x1b_Gi=1,p={given},r=2;OK\x1b\\"),
            ),
            (
                format!("\x1b_Gi=1,p={free};OK\x1b\\"),
                format!("\x1b_Gi=1,p={free};OK\x1b\\"),
            ),
            (
                format!("\x1b[0n\x1b_Gi=1,I=2,p={given};OK\x1b\\,p={given};"),
                format!("\x1b[0n\x1b_Gi=1,I=2;OK\x1b\\,p={given};"),
            ),
            (format!(",p={given};"), format!(",p={given};")),
        ] {
            let answered = ledger.reply(reply.into_bytes());
            assert_eq!(String::from_utf8(answered).unwrap(), expected);
        }
    }
}
