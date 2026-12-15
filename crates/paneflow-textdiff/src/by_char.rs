use crate::iterable::{lcs, ChangeBuilder, Changes};
use crate::text::is_punctuation_byte;

pub(crate) fn compare_punctuation(text1: &str, text2: &str) -> Changes {
    let chars1 = punctuation_chars(text1);
    let chars2 = punctuation_chars(text2);
    let changes = lcs(
        chars1.code_points.iter().copied(),
        chars2.code_points.iter().copied(),
    );
    let mut builder = ChangeBuilder::new(text1.len(), text2.len());
    for range in changes.unchanged() {
        let count = range.end1 - range.start1;
        for i in 0..count {
            let offset1 = chars1.offsets[range.start1 + i];
            let offset2 = chars2.offsets[range.start2 + i];
            builder.mark_equal_one(offset1, offset2);
        }
    }
    builder.finish()
}

struct CodePointsOffsets {
    code_points: Vec<char>,
    offsets: Vec<usize>,
}

fn punctuation_chars(text: &str) -> CodePointsOffsets {
    let mut code_points = Vec::new();
    let mut offsets = Vec::new();
    for (offset, byte) in text.bytes().enumerate() {
        if is_punctuation_byte(byte) {
            code_points.push(char::from(byte));
            offsets.push(offset);
        }
    }
    CodePointsOffsets {
        code_points,
        offsets,
    }
}
