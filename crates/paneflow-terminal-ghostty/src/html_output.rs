use std::fmt::Write as _;

use crate::Rgb;

const ROOT: &str = "<div style=\"font-family: monospace; white-space: pre;\">";
const STYLE_OPEN: &str = "<div style=\"display: inline;";
const LINK_OPEN: &str = "<a href=\"";
const PALETTE_REFERENCE: &str = "var(--vt-palette-";
const LINK_SCHEMES: [&str; 3] = ["https:", "http:", "mailto:"];

pub(crate) struct PageColors {
    pub(crate) foreground: Option<Rgb>,
    pub(crate) background: Option<Rgb>,
    pub(crate) palette: [Rgb; crate::PALETTE_LEN],
}

#[derive(Default)]
struct Pen {
    style: Option<String>,
    link: Option<String>,
}

pub(crate) fn safe_page(formatted: &str, colors: &PageColors) -> String {
    let mut output = String::with_capacity(formatted.len());
    let mut wanted = Pen::default();
    let mut open = Pen::default();
    let mut styled = false;
    let mut rest = formatted;
    while !rest.is_empty() {
        let text_end = rest.find('<').unwrap_or(rest.len());
        if text_end > 0 {
            let (text, after) = rest.split_at(text_end);
            move_pen(&mut output, &mut open, &wanted);
            output.push_str(text);
            rest = after;
            continue;
        }
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let (tag, after) = rest.split_at(tag_end + 1);
        rest = after;
        if tag == ROOT {
            open_root(&mut output, colors);
        } else if let Some(style) = tag.strip_prefix(STYLE_OPEN) {
            styled = true;
            wanted.style = Some(resolved_style(style.trim_end_matches("\">"), colors));
        } else if let Some(address) = tag.strip_prefix(LINK_OPEN) {
            wanted.link = safe_address(address.trim_end_matches("\">"));
        } else if tag == "</a>" {
            wanted.link = None;
        } else if tag == "</div>" && styled {
            styled = false;
            wanted.style = None;
        } else if tag == "</div>" {
            move_pen(&mut output, &mut open, &Pen::default());
            output.push_str("</div>");
        }
    }
    output
}

fn open_root(output: &mut String, colors: &PageColors) {
    output.push_str(ROOT.trim_end_matches("\">"));
    for (property, color) in [
        ("color", colors.foreground),
        ("background-color", colors.background),
    ] {
        if let Some(color) = color {
            output.push(' ');
            output.push_str(property);
            output.push_str(": ");
            push_rgb(output, color);
            output.push(';');
        }
    }
    output.push_str("\">");
}

fn move_pen(output: &mut String, open: &mut Pen, wanted: &Pen) {
    if open.style != wanted.style {
        if open.link.take().is_some() {
            output.push_str("</a>");
        }
        if open.style.take().is_some() {
            output.push_str("</span>");
        }
        if let Some(style) = &wanted.style {
            output.push_str("<span style=\"");
            output.push_str(style);
            output.push_str("\">");
            open.style = Some(style.clone());
        }
    }
    if open.link != wanted.link {
        if open.link.take().is_some() {
            output.push_str("</a>");
        }
        if let Some(link) = &wanted.link {
            output.push_str("<a rel=\"noopener noreferrer\" style=\"color: inherit;\" href=\"");
            output.push_str(link);
            output.push_str("\">");
            open.link = Some(link.clone());
        }
    }
}

fn resolved_style(style: &str, colors: &PageColors) -> String {
    let mut resolved = String::with_capacity(style.len());
    let mut rest = style;
    while let Some((before, reference)) = rest.split_once(PALETTE_REFERENCE) {
        resolved.push_str(before);
        let (index, after) = reference.split_once(')').unwrap_or((reference, ""));
        if let Some(color) = index
            .parse::<usize>()
            .ok()
            .and_then(|index| colors.palette.get(index))
        {
            push_rgb(&mut resolved, *color);
        }
        rest = after;
    }
    resolved.push_str(rest);
    resolved
}

fn push_rgb(output: &mut String, color: Rgb) {
    let _ = write!(output, "rgb({}, {}, {})", color.r, color.g, color.b);
}

fn safe_address(escaped: &str) -> Option<String> {
    let lowered = escaped
        .get(..escaped.find(':')? + 1)?
        .to_ascii_lowercase();
    LINK_SCHEMES
        .contains(&lowered.as_str())
        .then(|| percent_encoded(escaped))
}

fn percent_encoded(escaped: &str) -> String {
    let mut address = String::with_capacity(escaped.len());
    let mut rest = escaped;
    while let Some((before, reference)) = rest.split_once("&#") {
        address.push_str(before);
        let (number, after) = reference.split_once(';').unwrap_or((reference, ""));
        match number.parse::<u8>() {
            Ok(byte) if !byte.is_ascii() => {
                let _ = write!(address, "%{byte:02X}");
            }
            _ => {
                address.push_str("&#");
                address.push_str(number);
                address.push(';');
            }
        }
        rest = after;
    }
    address.push_str(rest);
    address
}
