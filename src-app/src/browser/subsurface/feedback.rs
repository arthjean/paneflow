use std::collections::BTreeSet;

pub(crate) const ENTRY_BYTES: usize = 16;

pub(crate) fn parse_table(bytes: &[u8]) -> Vec<(u32, u64)> {
    let (entries, _) = bytes.as_chunks::<ENTRY_BYTES>();
    entries
        .iter()
        .map(|entry| {
            let mut format = [0u8; 4];
            let mut modifier = [0u8; 8];
            format.copy_from_slice(&entry[0..4]);
            modifier.copy_from_slice(&entry[8..16]);
            (u32::from_ne_bytes(format), u64::from_ne_bytes(modifier))
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn encode_table(entries: &[(u32, u64)]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(entries.len() * ENTRY_BYTES);
    for (format, modifier) in entries {
        bytes.extend_from_slice(&format.to_ne_bytes());
        bytes.extend_from_slice(&[0u8; 4]);
        bytes.extend_from_slice(&modifier.to_ne_bytes());
    }
    bytes
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Feedback {
    table: Vec<(u32, u64)>,
    main_device: Option<Vec<u8>>,
    pending: BTreeSet<(u32, u64)>,
    formats: BTreeSet<(u32, u64)>,
    done: bool,
}

impl Feedback {
    pub(crate) fn table(&mut self, table: Vec<(u32, u64)>) {
        self.table = table;
    }

    pub(crate) fn main_device(&mut self, device: Vec<u8>) {
        self.main_device = Some(device);
    }

    pub(crate) fn tranche_formats(&mut self, indices: &[u8]) {
        let (pairs, _) = indices.as_chunks::<2>();
        for pair in pairs {
            let index = u16::from_ne_bytes(*pair) as usize;
            if let Some(entry) = self.table.get(index) {
                self.pending.insert(*entry);
            }
        }
    }

    pub(crate) fn tranche_done(&mut self) {}

    pub(crate) fn done(&mut self) {
        self.formats = std::mem::take(&mut self.pending);
        self.done = true;
    }

    #[cfg(test)]
    pub(crate) fn is_done(&self) -> bool {
        self.done
    }

    #[cfg(test)]
    pub(crate) fn has_main_device(&self) -> bool {
        self.main_device.is_some()
    }

    pub(crate) fn lists(&self, fourcc: u32, modifier: u64) -> bool {
        self.formats.contains(&(fourcc, modifier))
    }

    pub(crate) fn modifiers_for(&self, fourcc: u32) -> Vec<u64> {
        self.formats
            .iter()
            .filter(|(format, _)| *format == fourcc)
            .map(|(_, modifier)| *modifier)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARGB: u32 = u32::from_le_bytes(*b"AR24");
    const XRGB: u32 = u32::from_le_bytes(*b"XR24");

    fn indices(list: &[u16]) -> Vec<u8> {
        list.iter().flat_map(|index| index.to_ne_bytes()).collect()
    }

    #[test]
    fn every_tranche_contributes_the_formats_its_indices_name_in_the_table() {
        let table = [(ARGB, 0), (ARGB, 0x0300_0000_0060_6014), (XRGB, 0)];
        let mut feedback = Feedback::default();
        feedback.table(parse_table(&encode_table(&table)));
        feedback.main_device(vec![0; 8]);
        feedback.tranche_formats(&indices(&[1]));
        feedback.tranche_done();
        feedback.tranche_formats(&indices(&[2, 9]));
        feedback.tranche_done();
        assert!(!feedback.lists(ARGB, 0x0300_0000_0060_6014));
        feedback.done();
        assert!(feedback.is_done() && feedback.has_main_device());
        assert!(feedback.lists(ARGB, 0x0300_0000_0060_6014));
        assert!(feedback.lists(XRGB, 0));
        assert!(!feedback.lists(ARGB, 0));
        assert_eq!(feedback.modifiers_for(ARGB), [0x0300_0000_0060_6014]);
    }

    #[test]
    fn a_new_round_of_feedback_replaces_the_formats_of_the_last() {
        let mut feedback = Feedback::default();
        feedback.table(vec![(ARGB, 0), (ARGB, 7)]);
        feedback.tranche_formats(&indices(&[0]));
        feedback.done();
        feedback.tranche_formats(&indices(&[1]));
        feedback.done();
        assert!(!feedback.lists(ARGB, 0));
        assert!(feedback.lists(ARGB, 7));
    }
}
