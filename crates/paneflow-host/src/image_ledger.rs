use std::collections::{HashMap, HashSet};

use paneflow_terminal_ghostty::{DisplayTerminal, KittyGraphics};

use crate::image_relay::{Control, NEXT_COMMAND};

pub(crate) const MOST_IMAGE_OBJECTS: usize = 4096;
const COUNT_AGAIN_AFTER: usize = 1024;
const COUNT_AGAIN_DURING_AN_UPLOAD_AFTER: usize = 2048;
const FIRST_AUTOMATIC_IMAGE: u32 = 2_147_483_647;
const FIRST_NAMED_HERE: u32 = 0x8000_0000;
const LONG_SEARCH: usize = 1024;
pub(crate) const DELETE_EVERY_IMAGE: &[u8] = b"Ga=d,d=R,x=1,y=4294967295,q=2";

#[derive(Default)]
struct Upload {
    generation: u64,
    is_automatic: bool,
    is_numbered: bool,
}

pub(crate) struct ImageLedger {
    objects: usize,
    images: HashSet<u32>,
    ages: HashMap<(u32, u32), u64>,
    frames: HashMap<u32, usize>,
    has_numbered_frames: bool,
    parents: HashSet<u32>,
    now: u64,
    upload: Option<Upload>,
    next_automatic: u32,
    automatic_sent: usize,
    next_name: u32,
    worked_hard: bool,
}

impl Default for ImageLedger {
    fn default() -> Self {
        Self {
            objects: 0,
            images: HashSet::new(),
            ages: HashMap::new(),
            frames: HashMap::new(),
            has_numbered_frames: false,
            parents: HashSet::new(),
            now: 0,
            upload: None,
            next_automatic: FIRST_AUTOMATIC_IMAGE,
            automatic_sent: 0,
            next_name: FIRST_NAMED_HERE,
            worked_hard: false,
        }
    }
}

struct LiveImage {
    id: u32,
    is_numbered: bool,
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
    pub(crate) fn objects(&self) -> usize {
        self.objects
    }

    pub(crate) fn has_worked_hard(&mut self) -> bool {
        std::mem::take(&mut self.worked_hard)
    }

    pub(crate) fn everything_was_deleted(&mut self) {
        *self = Self {
            next_automatic: self.next_automatic,
            automatic_sent: self.automatic_sent,
            next_name: self.next_name,
            ..Self::default()
        };
    }

    pub(crate) fn name_for_a_placement(&mut self) -> u32 {
        let name = self.next_name;
        self.next_name = name.checked_add(1).unwrap_or(FIRST_NAMED_HERE);
        name
    }

    #[must_use]
    pub(crate) fn make_room_for(
        &mut self,
        control: Control<'_>,
        is_uploading: bool,
        terminal: Option<&DisplayTerminal>,
    ) -> Vec<u8> {
        let graphics = terminal.and_then(|terminal| terminal.kitty_graphics().ok().flatten());
        if let Some(graphics) = &graphics {
            self.learn_the_last_image(graphics);
        }
        let adds = matches!(control.action(), b"t" | b"T" | b"p" | b"f")
            && !(control.transmits() && control.only_continues());
        if !adds {
            return Vec::new();
        }
        let slack = if is_uploading {
            COUNT_AGAIN_DURING_AN_UPLOAD_AFTER
        } else {
            COUNT_AGAIN_AFTER
        };
        let room = if self.objects >= MOST_IMAGE_OBJECTS + slack {
            self.worked_hard = true;
            terminal
                .zip(graphics.as_ref())
                .and_then(|(terminal, graphics)| self.count_again(terminal, graphics))
                .unwrap_or_else(|| {
                    self.everything_was_deleted();
                    [DELETE_EVERY_IMAGE, NEXT_COMMAND].concat()
                })
        } else {
            Vec::new()
        };
        self.count(control, is_uploading, graphics.as_ref());
        room
    }

    fn count(
        &mut self,
        control: Control<'_>,
        is_uploading: bool,
        graphics: Option<&KittyGraphics<'_>>,
    ) {
        self.now += 1;
        let named = |key| {
            control
                .number(key)
                .and_then(|value| u32::try_from(value).ok())
                .filter(|value| *value > 0)
        };
        let (id, name) = (named(b'i'), named(b'p').unwrap_or(0));
        self.objects += if control.action() == b"T" { 2 } else { 1 };
        self.parents.extend(named(b'P'));
        if control.action() == b"f" {
            match id {
                Some(id) if !is_uploading => self.count_a_frame(id, named(b'r')),
                Some(_) => {}
                None => self.has_numbered_frames = true,
            }
            return;
        }
        if name > 0 {
            self.ages.insert((id.unwrap_or(0), name), self.now);
        }
        if control.action() == b"p" {
            return;
        }
        if let Some(id) = id {
            self.images.insert(id);
            self.ages.insert((id, 0), self.now);
            return;
        }
        let is_numbered = named(b'I').is_some();
        let mut upload = self
            .upload
            .take()
            .filter(|_| is_uploading)
            .unwrap_or_default();
        upload.generation = graphics
            .and_then(|graphics| graphics.generation().ok())
            .unwrap_or(0);
        upload.is_numbered |= is_numbered;
        upload.is_automatic |= !is_numbered;
        self.automatic_sent += usize::from(!is_numbered);
        self.upload = Some(upload);
    }

    fn count_a_frame(&mut self, id: u32, edited: Option<u32>) {
        let frames = self.frames.entry(id).or_default();
        let is_an_edit = edited
            .and_then(|edited| usize::try_from(edited).ok())
            .is_some_and(|edited| edited <= *frames + 1);
        *frames += usize::from(!is_an_edit);
    }

    fn learn_the_last_image(&mut self, graphics: &KittyGraphics<'_>) {
        let Some(upload) = &mut self.upload else {
            return;
        };
        let generation = graphics.generation().unwrap_or(0);
        if generation == upload.generation {
            return;
        }
        upload.generation = generation;
        let (is_automatic, is_numbered) = (upload.is_automatic, upload.is_numbered);
        let numbered = is_numbered.then(|| self.first_unknown_image(graphics, 1, 1));
        let automatic = is_automatic.then(|| self.last_automatic_image(graphics));
        for id in [numbered, automatic].into_iter().flatten().flatten() {
            self.images.insert(id);
            self.ages.insert((id, 0), self.now);
            self.upload = None;
        }
    }

    fn last_automatic_image(&mut self, graphics: &KittyGraphics<'_>) -> Option<u32> {
        let tries = self.automatic_sent + 1;
        self.worked_hard |= tries > LONG_SEARCH;
        let id = self
            .first_unknown_image(graphics, self.next_automatic, tries)
            .or_else(|| self.first_unknown_image(graphics, FIRST_AUTOMATIC_IMAGE, tries))?;
        self.next_automatic = id.wrapping_add(1);
        self.automatic_sent = 0;
        Some(id)
    }

    fn first_unknown_image(
        &self,
        graphics: &KittyGraphics<'_>,
        from: u32,
        tries: usize,
    ) -> Option<u32> {
        (from..=u32::MAX)
            .filter(|id| !self.images.contains(id))
            .take(tries)
            .find(|id| graphics.image(*id).is_some())
    }

    fn count_again(
        &mut self,
        terminal: &DisplayTerminal,
        graphics: &KittyGraphics<'_>,
    ) -> Option<Vec<u8>> {
        let mut images = self.live_images(graphics)?;
        let placements = self.live_placements(graphics, &mut images)?;
        let frames = self.live_frames(terminal, &mut images)?;
        self.objects = images.len() + placements.len() + frames;
        self.images = images.keys().copied().collect();
        self.parents.retain(|id| images.contains_key(id));
        self.has_numbered_frames = images
            .values()
            .any(|image| image.is_numbered && image.frames > 0);
        self.frames = images
            .values()
            .filter(|image| image.frames > 0)
            .map(|image| (image.id, image.frames))
            .collect();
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
        Some(self.delete_the_excess(&images, &placements))
    }

    fn live_images(&self, graphics: &KittyGraphics<'_>) -> Option<HashMap<u32, LiveImage>> {
        self.images
            .iter()
            .filter_map(|id| Some((*id, graphics.image(*id)?)))
            .map(|(id, image)| {
                let info = image.info().ok()?;
                let age = self.ages.get(&(id, 0)).copied().unwrap_or(0);
                let live = LiveImage {
                    id,
                    is_numbered: info.number > 0,
                    stored_bytes: info.len,
                    frame_bytes: (info.width as usize * info.height as usize * 4).max(1),
                    frames: 0,
                    placements: 0,
                    is_visible: false,
                    age,
                    last_used: age,
                };
                Some((id, live))
            })
            .collect()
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
            let image = images.get_mut(&found.image_id)?;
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

    fn live_frames(
        &self,
        terminal: &DisplayTerminal,
        images: &mut HashMap<u32, LiveImage>,
    ) -> Option<usize> {
        let usage = terminal.memory_usage().ok()?;
        let stored = if terminal.shows_alternate_screen().ok()? {
            usage.alternate_image_bytes
        } else {
            usage.primary_image_bytes
        };
        let still: usize = images.values().map(|image| image.stored_bytes).sum();
        let in_frames = usize::try_from(stored).ok()?.saturating_sub(still);
        if in_frames == 0 {
            return Some(0);
        }
        for image in images.values_mut() {
            let sent = if image.is_numbered && self.has_numbered_frames {
                usize::MAX
            } else {
                self.frames.get(&image.id).copied().unwrap_or(0)
            };
            image.frames = sent.min(in_frames / image.frame_bytes);
        }
        let explained: usize = images
            .values()
            .map(|image| image.frames * image.frame_bytes)
            .sum();
        if explained < in_frames {
            for image in images.values_mut() {
                image.frames = in_frames / image.frame_bytes;
            }
        }
        let animated = || images.values().filter(|image| image.frames > 0);
        let most = in_frames / animated().map(|image| image.frame_bytes).min().unwrap_or(1);
        Some(
            animated()
                .map(|image| image.frames)
                .sum::<usize>()
                .min(most),
        )
    }

    fn delete_the_excess(
        &mut self,
        images: &HashMap<u32, LiveImage>,
        placements: &[LivePlacement],
    ) -> Vec<u8> {
        if self.objects <= MOST_IMAGE_OBJECTS {
            return Vec::new();
        }
        let mut order: Vec<(bool, u64, Excess)> = placements
            .iter()
            .filter(|placement| placement.name > 0)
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

fn deletion(selection: &str) -> Vec<u8> {
    [b"Ga=d,", selection.as_bytes(), b",q=2", NEXT_COMMAND].concat()
}

pub(crate) fn without_names_given_here(reply: Vec<u8>) -> Vec<u8> {
    const NAME: &[u8] = b",p=";
    if !reply.starts_with(b"\x1b_G") && !reply.windows(3).any(|start| start == b"\x1b_G") {
        return reply;
    }
    let mut kept = Vec::with_capacity(reply.len());
    let mut rest = reply.as_slice();
    while let Some(at) = rest.windows(NAME.len()).position(|key| key == NAME) {
        let value = &rest[at + NAME.len()..];
        let digits = value
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        let is_ours = std::str::from_utf8(&value[..digits])
            .ok()
            .and_then(|name| name.parse::<u32>().ok())
            .is_some_and(|name| name >= FIRST_NAMED_HERE);
        kept.extend_from_slice(&rest[..at]);
        if !is_ours {
            kept.extend_from_slice(&rest[at..at + NAME.len() + digits]);
        }
        rest = &value[digits..];
    }
    kept.extend_from_slice(rest);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_loses_only_the_name_the_program_did_not_give() {
        for (reply, expected) in [
            ("\x1b_Gi=1,p=2147483650;OK\x1b\\", "\x1b_Gi=1;OK\x1b\\"),
            ("\x1b_Gi=1,p=3;OK\x1b\\", "\x1b_Gi=1,p=3;OK\x1b\\"),
            (
                "\x1b[0n\x1b_Gi=1,I=2,p=2147483650;OK\x1b\\,p=x",
                "\x1b[0n\x1b_Gi=1,I=2;OK\x1b\\,p=x",
            ),
            (",p=2147483650", ",p=2147483650"),
        ] {
            assert_eq!(
                without_names_given_here(reply.as_bytes().to_vec()),
                expected.as_bytes()
            );
        }
    }
}
