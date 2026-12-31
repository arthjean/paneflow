use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::SharedString;

use crate::app::diff_dock::preview::image::{DecodedImage, ImageFailure, decode, probe};
use crate::app::diff_dock::preview::{
    OpenedFile, PreviewKind, format_size, preview_kind, read_head,
};

const MOST_TEXT: usize = 256 * 1024;
const LONGEST_LINE: usize = 2_000;
const KEPT_COPIES: Duration = Duration::from_secs(24 * 60 * 60);
const RARER_IMAGES: &[&str] = &["tga", "hdr", "pnm", "ppm", "pgm"];
const UNREADABLE_FILE: &str = "Paneflow can't read this file.";
const UNREADABLE_IMAGE: &str = "Paneflow can't read this image.";
const NOT_TEXT: &str = "Paneflow can't preview this kind of file. Use Open to open it in its app.";

pub(super) struct Text {
    pub(super) lines: Arc<[SharedString]>,
    pub(super) widest: usize,
    pub(super) is_cut: bool,
}

pub(super) enum Content {
    Image(DecodedImage),
    Text(Text),
    Folder,
    Refused(SharedString),
}

pub(super) struct Loaded {
    pub(super) content: Content,
    pub(super) size: Option<u64>,
}

impl Loaded {
    fn refused(reason: impl Into<SharedString>, size: Option<u64>) -> Self {
        Self {
            content: Content::Refused(reason.into()),
            size,
        }
    }

    pub(super) fn facts(&self, name: &str) -> Vec<String> {
        let extension = Path::new(name)
            .extension()
            .map(|extension| extension.to_string_lossy().to_uppercase());
        let kind = |plain: &str, named: &str| match &extension {
            Some(extension) => format!("{extension} {named}"),
            None => plain.to_owned(),
        };
        let mut facts = match &self.content {
            Content::Text(text) => {
                let mark = if text.is_cut { "+" } else { "" };
                let count = text.lines.len();
                let unit = if count == 1 { "line" } else { "lines" };
                vec![kind("Text", "text"), format!("{count}{mark} {unit}")]
            }
            Content::Image(image) => vec![
                kind("Image", "image"),
                format!("{} × {}", image.width, image.height),
            ],
            Content::Folder => vec!["Folder".to_owned()],
            Content::Refused(_) => Vec::new(),
        };
        facts.extend(self.size.map(format_size));
        facts
    }
}

fn is_an_image(path: &Path) -> bool {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase());
    preview_kind(path) == PreviewKind::Image
        || extension.is_some_and(|extension| RARER_IMAGES.contains(&extension.as_str()))
}

fn load_image(path: &Path, size: u64) -> Loaded {
    let decoded = match probe(path, size) {
        OpenedFile::Image(probe) => decode(path, probe),
        OpenedFile::NoPreview(refusal) => Err(ImageFailure::Refused(refusal)),
        _ => Err(ImageFailure::Unreadable),
    };
    match decoded {
        Ok(image) => Loaded {
            content: Content::Image(image),
            size: Some(size),
        },
        Err(ImageFailure::Unreadable) => Loaded::refused(UNREADABLE_IMAGE, Some(size)),
        Err(ImageFailure::Refused(refusal)) => Loaded::refused(
            refusal.reason.unwrap_or_else(|| UNREADABLE_IMAGE.into()),
            Some(size),
        ),
    }
}

fn wide_text(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units: Vec<u16> = bytes.as_chunks().0.iter().map(|pair| unit(*pair)).collect();
    String::from_utf16_lossy(&units)
}

fn read_as_text(bytes: &[u8]) -> Option<String> {
    match bytes {
        [0xff, 0xfe, rest @ ..] => Some(wide_text(rest, u16::from_le_bytes)),
        [0xfe, 0xff, rest @ ..] => Some(wide_text(rest, u16::from_be_bytes)),
        _ if bytes.contains(&0) => None,
        _ => {
            let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
            Some(String::from_utf8_lossy(bytes).into_owned())
        }
    }
}

fn shown_line(line: &str) -> SharedString {
    let line = line.replace('\t', "    ");
    match line.char_indices().nth(LONGEST_LINE) {
        Some((end, _)) => format!("{}…", &line[..end]).into(),
        None => line.into(),
    }
}

fn text_of(bytes: &[u8]) -> Option<Text> {
    let is_cut = bytes.len() > MOST_TEXT;
    let mut text = read_as_text(&bytes[..bytes.len().min(MOST_TEXT)])?;
    if is_cut && let Some(end) = text.rfind('\n') {
        text.truncate(end);
    }
    let lines: Arc<[SharedString]> = text.lines().map(shown_line).collect();
    let widest = lines
        .iter()
        .enumerate()
        .max_by_key(|(_, line)| line.chars().count())
        .map_or(0, |(index, _)| index);
    Some(Text {
        lines,
        widest,
        is_cut,
    })
}

pub(super) fn load(path: &Path) -> Loaded {
    let Ok(_shares) = paneflow_git::user_open::refuse_a_hidden_share(path) else {
        return Loaded::refused(UNREADABLE_FILE, None);
    };
    let Ok(told) = std::fs::metadata(path) else {
        return Loaded::refused(UNREADABLE_FILE, None);
    };
    if told.is_dir() {
        return Loaded {
            content: Content::Folder,
            size: None,
        };
    }
    if !told.is_file() {
        return Loaded::refused(UNREADABLE_FILE, None);
    }
    let size = told.len();
    if is_an_image(path) {
        return load_image(path, size);
    }
    match read_head(path, MOST_TEXT + 1).map(|bytes| text_of(&bytes)) {
        Ok(Some(text)) => Loaded {
            content: Content::Text(text),
            size: Some(size),
        },
        Ok(None) => Loaded::refused(NOT_TEXT, Some(size)),
        Err(_) => Loaded::refused(UNREADABLE_FILE, Some(size)),
    }
}

pub(super) fn copies_folder() -> Option<PathBuf> {
    paneflow_home::cache_dir().map(|cache| cache.join("quick-look"))
}

fn is_old(path: &Path) -> bool {
    let copied = std::fs::symlink_metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .and_then(|told| told.created().or_else(|_| told.modified()).ok());
    copied
        .and_then(|copied| SystemTime::now().duration_since(copied).ok())
        .is_some_and(|age| age > KEPT_COPIES)
}

pub(super) fn delete_old_copies(folder: &Path) {
    let entries = |folder: &Path| {
        let listed = std::fs::read_dir(folder).into_iter().flatten().flatten();
        listed.map(|entry| entry.path()).collect::<Vec<_>>()
    };
    let copies = entries(folder).into_iter().flat_map(|host| entries(&host));
    for copy in copies.filter(|copy| is_old(copy)) {
        if let Err(error) = std::fs::remove_file(&copy) {
            log::info!("old preview {}: {error}", copy.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(name: &str, bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        (folder, path)
    }

    fn facts(name: &str, bytes: &[u8]) -> String {
        let (_folder, path) = written(name, bytes);
        load(&path).facts(name).join(", ")
    }

    fn lines(bytes: &[u8]) -> Vec<String> {
        let (_folder, path) = written("a.txt", bytes);
        match load(&path).content {
            Content::Text(text) => text.lines.iter().map(ToString::to_string).collect(),
            _ => panic!("not text"),
        }
    }

    #[test]
    fn text_reads_in_the_encodings_its_first_bytes_tell() {
        assert_eq!(lines(b"\xef\xbb\xbfa\tb\r\nc\n"), ["a    b", "c"]);
        assert_eq!(lines(b"\xff\xfeh\0i\0"), ["hi"]);
        assert_eq!(lines(b"\xfe\xff\0h\0i"), ["hi"]);
        assert!(lines(b"").is_empty());
    }

    #[test]
    fn a_file_says_what_it_holds() {
        assert_eq!(facts("a.rs", b"one\ntwo\n"), "RS text, 2 lines, 8 bytes");
        assert_eq!(facts("LICENSE", b"one"), "Text, 1 line, 3 bytes");
        let long = "0123456789abcde\n".repeat(20_000);
        let told = facts("a.log", long.as_bytes());
        assert_eq!(told, "LOG text, 16384+ lines, 312 KB");
    }

    #[test]
    fn images_open_with_their_size_and_other_bytes_do_not() {
        let mut picture = std::io::Cursor::new(Vec::new());
        ::image::RgbaImage::new(3, 2)
            .write_to(&mut picture, ::image::ImageFormat::Tga)
            .unwrap();
        let picture = picture.into_inner();
        assert!(facts("a.tga", &picture).starts_with("TGA image, 3 × 2, "));

        for (name, bytes, reason) in [
            ("a.png", b"nothing".as_slice(), UNREADABLE_IMAGE),
            ("a.bin", b"a\0b", NOT_TEXT),
        ] {
            let (_folder, path) = written(name, bytes);
            match load(&path).content {
                Content::Refused(said) => assert_eq!(said, reason),
                _ => panic!("{name} was shown"),
            }
        }
    }

    #[test]
    fn a_folder_and_a_file_that_left_are_told_apart() {
        let folder = tempfile::tempdir().unwrap();
        assert!(matches!(load(folder.path()).content, Content::Folder));
        let gone = load(&folder.path().join("gone"));
        assert!(matches!(gone.content, Content::Refused(said) if said == UNREADABLE_FILE));
    }
}
