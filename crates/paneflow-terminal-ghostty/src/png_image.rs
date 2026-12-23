use std::io::Cursor;

use crate::limits::IMAGE_STORAGE_BYTES;
use crate::{DecodedImage, Result, set_png_decoder};

const MAX_IMAGE_SIDE: u32 = 8192;
const RGBA_BYTES: usize = 4;
const DECODER_WORKING_BYTES: usize = 64 * 1024 * 1024;

pub fn install_png_decoder() -> Result<()> {
    set_png_decoder(Some(decode_png))
}

#[must_use]
pub fn decode_png(bytes: &[u8]) -> Option<DecodedImage> {
    let limits = png::Limits {
        bytes: DECODER_WORKING_BYTES,
    };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), limits);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = (reader.info().width, reader.info().height);
    let pixels = (width as usize).checked_mul(height as usize)?;
    if width.max(height) > MAX_IMAGE_SIDE || pixels > IMAGE_STORAGE_BYTES / RGBA_BYTES {
        return None;
    }
    let mut samples = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut samples).ok()?;
    samples.truncate(frame.buffer_size());
    let rgba = match frame.color_type {
        png::ColorType::Rgba => samples,
        png::ColorType::Rgb => widened(&samples, |&[r, g, b]: &[u8; 3]| [r, g, b, u8::MAX]),
        png::ColorType::GrayscaleAlpha => widened(&samples, |&[y, a]: &[u8; 2]| [y, y, y, a]),
        png::ColorType::Grayscale => widened(&samples, |&[y]: &[u8; 1]| [y, y, y, u8::MAX]),
        png::ColorType::Indexed => return None,
    };
    (rgba.len() == pixels * RGBA_BYTES).then_some(DecodedImage {
        width,
        height,
        rgba,
    })
}

fn widened<const N: usize>(
    samples: &[u8],
    pixel: impl Fn(&[u8; N]) -> [u8; RGBA_BYTES],
) -> Vec<u8> {
    let (pixels, _) = samples.as_chunks::<N>();
    pixels.iter().flat_map(pixel).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(color: png::ColorType, depth: png::BitDepth, side: (u32, u32), data: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, side.0, side.1);
        encoder.set_color(color);
        encoder.set_depth(depth);
        if color == png::ColorType::Indexed {
            encoder.set_palette(vec![9, 8, 7, 1, 2, 3]);
            encoder.set_trns(vec![255, 0]);
        }
        let mut writer = encoder.write_header().expect("header");
        writer.write_image_data(data).expect("pixels");
        writer.finish().expect("end");
        bytes
    }

    #[test]
    fn every_png_color_type_becomes_rgba() {
        use png::{BitDepth::*, ColorType::*};
        let cases: [(_, _, &[u8], [u8; 8]); 6] = [
            (Rgba, Eight, &[1, 2, 3, 4, 5, 6, 7, 8], [1, 2, 3, 4, 5, 6, 7, 8]),
            (Rgb, Eight, &[1, 2, 3, 4, 5, 6], [1, 2, 3, 255, 4, 5, 6, 255]),
            (Grayscale, Eight, &[7, 9], [7, 7, 7, 255, 9, 9, 9, 255]),
            (GrayscaleAlpha, Eight, &[7, 1, 9, 2], [7, 7, 7, 1, 9, 9, 9, 2]),
            (Grayscale, One, &[0b0100_0000], [0, 0, 0, 255, 255, 255, 255, 255]),
            (Indexed, One, &[0b0100_0000], [9, 8, 7, 255, 1, 2, 3, 0]),
        ];
        for (color, depth, data, expected) in cases {
            let image = decode_png(&png(color, depth, (2, 1), data)).expect("decodes");
            assert_eq!((image.width, image.height), (2, 1));
            assert_eq!(image.rgba, expected, "{color:?}");
        }
    }

    #[test]
    fn an_image_larger_than_the_storage_or_cut_short_is_refused() {
        let largest = vec![0; 4096 * 2048];
        let gray = |side, data: &[u8]| {
            png(png::ColorType::Grayscale, png::BitDepth::Eight, side, data)
        };
        let fits = gray((4096, 2048), &largest);
        assert!(decode_png(&fits).is_some());
        assert!(decode_png(&fits[..fits.len() / 2]).is_none());
        let over = gray((4097, 2048), &vec![0; 4097 * 2048]);
        assert!(decode_png(&over).is_none());
        assert!(decode_png(&gray((8193, 1), &[0; 8193])).is_none());
        assert!(decode_png(b"").is_none());
    }
}
