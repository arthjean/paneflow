use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::{ImageFormat, ImageReader, Limits};
use paneflow_highlights::{LexDocument, language_for_path};
use pulldown_cmark::{Event, Parser, Tag};
use unicode_width::UnicodeWidthChar;

const PAGE_BYTES: usize = 64 * 1024;
const IMAGE_BYTES: u64 = 12 * 1024 * 1024;
const SAMPLE_BYTES: u64 = 4 * 1024;
const ENCODED_CHUNK: usize = 4096;

#[derive(Default)]
pub(super) struct Page {
    pub lines: Vec<String>,
    pub previous: u64,
    pub next: Option<u64>,
    pub graphic: Option<Vec<u8>>,
}

pub(super) fn clean(text: &str, width: usize) -> String {
    let mut remaining = width;
    let mut visible = String::new();
    for ch in text.chars() {
        if ch == '\t' {
            let spaces = remaining.min(4);
            visible.extend(std::iter::repeat_n(' ', spaces));
            remaining -= spaces;
            continue;
        }
        let ch = if ch.is_control() { '�' } else { ch };
        let cells = ch.width().unwrap_or(0);
        if cells > remaining || visible.len() >= width.saturating_mul(16) {
            break;
        }
        remaining -= cells;
        visible.push(ch);
    }
    visible
}

pub(super) fn directory(path: &Path, at: u64, rows: usize, cols: usize) -> io::Result<Page> {
    let _local = paneflow_git::shares::refuse_indirect_shares(path).map_err(io::Error::other)?;
    let skip = usize::try_from(at).map_err(io::Error::other)?;
    let mut entries = std::fs::read_dir(path)?.skip(skip);
    let mut lines = entries
        .by_ref()
        .take(rows)
        .map(|entry| {
            let entry = entry?;
            let name = entry.file_name();
            let suffix = if entry.file_type()?.is_dir() { "/" } else { "" };
            Ok(clean(&format!("{}{suffix}", name.to_string_lossy()), cols))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let next = entries.next().is_some().then_some(at + lines.len() as u64);
    if lines.is_empty() {
        lines.push("This folder is empty.".into());
    }
    Ok(Page {
        lines,
        previous: at.saturating_sub(rows as u64),
        next,
        graphic: None,
    })
}

pub(super) fn open(path: &Path) -> io::Result<File> {
    let _local = paneflow_git::shares::refuse_indirect_shares(path).map_err(io::Error::other)?;
    paneflow_home::open_regular_for_reading(path).map(|(file, _)| file)
}

fn image(
    file: &mut (impl Read + Seek),
    size: u64,
    format: ImageFormat,
    width: u32,
    height: u32,
) -> io::Result<(Vec<u8>, (u32, u32))> {
    if size > IMAGE_BYTES {
        return Err(io::Error::other(
            "The encoded image is too large to preview.",
        ));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take(IMAGE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > IMAGE_BYTES {
        return Err(io::Error::other(
            "The encoded image is too large to preview.",
        ));
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8_192);
    limits.max_image_height = Some(8_192);
    limits.max_alloc = Some(48 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(io::Error::other)?;
    let dimensions = (decoded.width(), decoded.height());
    let mut png = Cursor::new(Vec::new());
    decoded
        .thumbnail(width.clamp(1, 960), height.clamp(1, 960))
        .write_to(&mut png, ImageFormat::Png)
        .map_err(io::Error::other)?;
    Ok((png.into_inner(), dimensions))
}

pub(super) fn write_image(
    screen: &paneflow_host::drawn::Screen,
    png: &[u8],
) -> Result<(), paneflow_host::drawn::ScreenClosed> {
    let encoded = STANDARD.encode(png);
    let mut packets = encoded.as_bytes().chunks(ENCODED_CHUNK).peekable();
    let mut first = true;
    while let Some(packet) = packets.next() {
        let more = u8::from(packets.peek().is_some());
        let prefix = if first {
            "\x1b_Ga=T,f=100,i=1,q=2,m="
        } else {
            "\x1b_Gm="
        };
        let mut frame = format!("{prefix}{more};").into_bytes();
        frame.extend_from_slice(packet);
        frame.extend_from_slice(b"\x1b\\");
        screen.write(&frame)?;
        first = false;
    }
    Ok(())
}

fn binary(sample: &[u8]) -> bool {
    if sample
        .iter()
        .any(|byte| matches!(byte, 0..=8 | 11 | 14..=31 | 127))
    {
        return true;
    }
    std::str::from_utf8(sample).is_err_and(|error| error.error_len().is_some())
}

pub(super) fn file(
    mut file: impl Read + Seek,
    name: &Path,
    mime: Option<&str>,
    at: u64,
    rows: usize,
    cols: usize,
) -> io::Result<Page> {
    let size = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(0))?;
    let mut sample = Vec::new();
    (&mut file).take(SAMPLE_BYTES).read_to_end(&mut sample)?;
    if let Some(format) = image::guess_format(&sample)
        .ok()
        .filter(|format| format.reading_enabled())
    {
        let graphic = image(
            &mut file,
            size,
            format,
            (cols as u32) * 8,
            (rows as u32) * 16,
        );
        match graphic {
            Ok((graphic, (width, height))) => {
                return Ok(Page {
                    lines: vec![clean(&format!("Image · {width} × {height}"), cols)],
                    graphic: Some(graphic),
                    ..Page::default()
                });
            }
            Err(error) if binary(&sample) => {
                return Ok(Page {
                    lines: vec![clean(&error.to_string(), cols)],
                    ..Page::default()
                });
            }
            Err(_) => {}
        }
    }
    let text_mime = mime.is_some_and(|mime| mime.starts_with("text/"));
    if !text_mime && binary(&sample) {
        let mut lines = vec![
            clean(&format!("Binary file · {size} bytes"), cols),
            clean(mime.unwrap_or("application/octet-stream"), cols),
        ];
        let preview = sample
            .iter()
            .take(12)
            .fold(String::new(), |mut text, byte| {
                let _ = write!(text, "{byte:02X} ");
                text
            });
        lines.push(clean(&preview, cols));
        return Ok(Page {
            lines,
            ..Page::default()
        });
    }
    let at = at.min(size);
    let look_behind = at.saturating_sub(PAGE_BYTES as u64);
    file.seek(SeekFrom::Start(look_behind))?;
    let mut earlier = Vec::new();
    (&mut file)
        .take(at - look_behind)
        .read_to_end(&mut earlier)?;
    let previous = look_behind + page_start(&earlier, rows) as u64;
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = Vec::new();
    file.take(PAGE_BYTES as u64).read_to_end(&mut bytes)?;
    let mut page = text(&bytes, name, mime, at, size, rows, cols);
    page.previous = previous;
    Ok(page)
}

fn page_start(prior: &[u8], rows: usize) -> usize {
    let prior = prior.strip_suffix(b"\n").unwrap_or(prior);
    prior
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, byte)| **byte == b'\n')
        .nth(rows.saturating_sub(1))
        .map(|(index, _)| index + 1)
        .unwrap_or_default()
}

pub(super) fn text(
    bytes: &[u8],
    path: &Path,
    mime: Option<&str>,
    at: u64,
    size: u64,
    rows: usize,
    cols: usize,
) -> Page {
    let bytes = &bytes[..bytes.len().min(PAGE_BYTES)];
    let end: usize = bytes
        .split_inclusive(|byte| *byte == b'\n')
        .take(rows)
        .map(<[u8]>::len)
        .sum();
    let text = String::from_utf8_lossy(&bytes[..end]);
    let markdown = mime == Some("text/markdown")
        || path
            .extension()
            .and_then(|part| part.to_str())
            .is_some_and(|part| {
                part.eq_ignore_ascii_case("md") || part.eq_ignore_ascii_case("markdown")
            });
    let lines = if markdown {
        text.lines().map(|line| markdown_line(line, cols)).collect()
    } else {
        let lexed =
            language_for_path(path).and_then(|language| LexDocument::lex(&text, language).ok());
        text.lines()
            .enumerate()
            .map(|(row, line)| {
                let tokens = lexed.as_ref().and_then(|doc| doc.line_tokens(row).ok());
                match tokens {
                    Some(tokens) => colored_line(line, &tokens, cols),
                    None => clean(line, cols),
                }
            })
            .collect()
    };
    let next = (at + (end as u64) < size && end > 0).then_some(at + end as u64);
    let previous = page_start(&bytes[..end], rows);
    Page {
        lines,
        previous: at.saturating_sub(end.saturating_sub(previous) as u64),
        next,
        graphic: None,
    }
}

fn markdown_line(line: &str, cols: usize) -> String {
    let mut rendered = String::new();
    let mut headline = false;
    for event in Parser::new(line) {
        match event {
            Event::Text(text) | Event::Code(text) => rendered.push_str(&text),
            Event::Start(Tag::Heading { .. }) => headline = true,
            Event::Start(Tag::Item) => rendered.push_str("• "),
            Event::SoftBreak | Event::HardBreak => rendered.push(' '),
            _ => {}
        }
    }
    let line = clean(&rendered, cols);
    if headline {
        format!("\x1b[1m{line}\x1b[0m")
    } else {
        line
    }
}

fn colored_line(line: &str, tokens: &[paneflow_highlights::Token], cols: usize) -> String {
    let mut result = String::new();
    let mut used = 0;
    let mut cursor = 0;
    for token in tokens {
        if token.range.start < cursor || used >= cols {
            break;
        }
        let (Some(gap), Some(fragment)) = (
            line.get(cursor..token.range.start),
            line.get(token.range.clone()),
        ) else {
            break;
        };
        let visible = clean(gap, cols - used);
        used += visible
            .chars()
            .filter_map(UnicodeWidthChar::width)
            .sum::<usize>();
        result.push_str(&visible);
        let visible = clean(fragment, cols - used);
        used += visible
            .chars()
            .filter_map(UnicodeWidthChar::width)
            .sum::<usize>();
        let name = token.id.name();
        let category = name.split_once('.').map_or(name, |(category, _)| category);
        let color = match category {
            "comment" => "90",
            "keyword" | "control" => "95",
            "string" | "character" => "92",
            "number" | "constant" => "93",
            "function" | "type" => "96",
            _ => "39",
        };
        let _ = write!(result, "\x1b[{color}m{visible}\x1b[0m");
        cursor = token.range.end;
    }
    if let Some(suffix) = line.get(cursor..) {
        result.push_str(&clean(suffix, cols.saturating_sub(used)));
    }
    result
}
