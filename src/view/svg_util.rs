//! Shared zero-dependency SVG formatting and lossless stored-DEFLATE RGB PNG + Base64 encoders.
//!
//! Shared between M6 local city-plan SVG export (`city_plan_svg`) and global atlas SVG export
//! (`global_map_svg`) to keep serialization and sRGB color conversion single-sourced (DRY/SSOT).

use std::fmt::Write as _;

/// Writes a `<polyline>` element with the given stroke color and width.
pub(super) fn write_svg_polyline(out: &mut String, pts: &[(f32, f32)], stroke: &str, width: f32) {
    let _ = write!(out, "<polyline points=\"");
    write_points(out, pts);
    let _ = writeln!(out, "\" stroke=\"{stroke}\" stroke-width=\"{width:.2}\"/>");
}

/// Writes space-separated `x,y` coordinates with one decimal place.
pub(super) fn write_points(out: &mut String, pts: &[(f32, f32)]) {
    for (i, &(x, y)) in pts.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let _ = write!(out, "{x:.1},{y:.1}");
    }
}

/// Formats an sRGB `[r, g, b]` triple as `#rrggbb`.
pub(super) fn hex_rgb(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// Formats an unpremultiplied sRGB `[r, g, b, a]` color as CSS `rgba(r,g,b,a)`.
pub(super) fn rgba_css(c: [u8; 4]) -> String {
    format!(
        "rgba({},{},{},{:.2})",
        c[0],
        c[1],
        c[2],
        f32::from(c[3]) / 255.0
    )
}

/// Converts a single linear light component in `[0, 1]` to 8-bit sRGB (IEC 61966-2-1).
#[inline]
pub(super) fn linear_to_srgb_u8(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Converts linear RGBA `[r, g, b, a]` to CSS `rgba(r,g,b,a)` in sRGB space.
pub(super) fn linear_rgba_to_css(c: [f32; 4]) -> String {
    format!(
        "rgba({},{},{},{:.2})",
        linear_to_srgb_u8(c[0]),
        linear_to_srgb_u8(c[1]),
        linear_to_srgb_u8(c[2]),
        c[3].clamp(0.0, 1.0)
    )
}

/// Escapes XML special characters for safe SVG text and attribute emission.
pub(super) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Encodes an 8-bit RGB raster buffer (`width * height * 3` bytes) as a valid RFC 2083 PNG
/// using uncompressed RFC 1950/1951 DEFLATE stored blocks (zero external dependencies).
pub(super) fn encode_stored_rgb_png(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    let row_bytes = (width as usize) * 3;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..(height as usize) {
        raw.push(0u8); // Filter type 0: None
        let start = y * row_bytes;
        raw.extend_from_slice(&rgb[start..start + row_bytes]);
    }

    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78); // CMF: deflate, 32K window
    zlib.push(0x01); // FLG: no dict, check bits (0x7801 % 31 == 0)
    const MAX_BLOCK: usize = 65_535;
    let mut offset = 0usize;
    while offset < raw.len() {
        let len = (raw.len() - offset).min(MAX_BLOCK);
        let is_last = offset + len == raw.len();
        zlib.push(u8::from(is_last)); // BFINAL | BTYPE=00 (stored)
        let len_u16 = len as u16;
        zlib.extend_from_slice(&len_u16.to_le_bytes());
        zlib.extend_from_slice(&(!len_u16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 128);
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // truecolor RGB
    write_png_chunk(&mut png, *b"IHDR", &ihdr);
    write_png_chunk(&mut png, *b"IDAT", &zlib);
    write_png_chunk(&mut png, *b"IEND", &[]);
    png
}

fn write_png_chunk(dst: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    dst.extend_from_slice(&(data.len() as u32).to_be_bytes());
    dst.extend_from_slice(&kind);
    dst.extend_from_slice(data);
    let mut crc = 0xFFFF_FFFF_u32;
    crc = crc32_update(crc, &kind);
    crc = crc32_update(crc, data);
    dst.extend_from_slice(&(!crc).to_be_bytes());
}

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc
}

fn adler32(bytes: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in bytes {
        s1 = (s1 + u32::from(b)) % MOD;
        s2 = (s2 + s1) % MOD;
    }
    (s2 << 16) | s1
}

/// Encodes arbitrary bytes as standard RFC 4648 Base64.
pub(super) fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_rgb_png_has_valid_signature_and_chunks() {
        let rgb = [255u8, 0, 0, 0, 255, 0, 0, 0, 255, 128, 128, 128];
        let png = encode_stored_rgb_png(2, 2, &rgb);
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
        assert_eq!(&png[12..16], b"IHDR");
        assert!(png.ends_with(b"IEND\xAE\x42\x60\x82"));
    }
}
