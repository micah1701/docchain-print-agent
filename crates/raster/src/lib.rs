//! Encoders for the two raster formats IPP printers take when they do not
//! take PDF: PWG raster (PWG 5102.4, `image/pwg-raster`) and Apple raster
//! (`image/urf`). Both compress each line the same way (a PackBits variant
//! over whole pixels, with a repeat count for identical lines); they differ
//! in their file and page headers.
//!
//! Pages are 8-bit sGray or 24-bit sRGB, chunky, top to bottom.

/// Pixel layout of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channels {
    /// One byte per pixel, sGray (0 black, 255 white).
    Gray,
    /// Three bytes per pixel, sRGB.
    Rgb,
}

impl Channels {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
        }
    }
}

/// One page of pixels.
#[derive(Debug, Clone, Copy)]
pub struct Page<'a> {
    pub width: u32,
    pub height: u32,
    /// Dots per inch, the same across and down.
    pub dpi: u32,
    pub channels: Channels,
    /// `height` rows of `width * bytes_per_pixel` bytes.
    pub pixels: &'a [u8],
}

impl Page<'_> {
    fn bytes_per_line(&self) -> usize {
        self.width as usize * self.channels.bytes_per_pixel()
    }

    fn check(&self) {
        assert!(
            self.width > 0 && self.height > 0 && self.dpi > 0,
            "empty page"
        );
        assert_eq!(
            self.pixels.len(),
            self.bytes_per_line() * self.height as usize,
            "pixel buffer does not match the page size"
        );
    }

    /// Page size in points (1/72 inch), rounded.
    fn size_points(&self) -> (u32, u32) {
        let points =
            |pixels: u32| ((pixels as u64 * 72 + self.dpi as u64 / 2) / self.dpi as u64) as u32;
        (points(self.width), points(self.height))
    }
}

/// Compresses a page's lines: for each run of up to 256 identical lines a
/// repeat byte (count - 1), then the line as runs of up to 128 repeated
/// pixels (count - 1, pixel) or literal pixels (257 - count, pixels).
fn compress(page: &Page<'_>, out: &mut Vec<u8>) {
    let line_length = page.bytes_per_line();
    let bpp = page.channels.bytes_per_pixel();
    let mut lines = page.pixels.chunks_exact(line_length).peekable();
    while let Some(line) = lines.next() {
        let mut repeat = 1;
        while repeat < 256 && lines.peek() == Some(&line) {
            lines.next();
            repeat += 1;
        }
        out.push((repeat - 1) as u8);
        compress_line(line, bpp, out);
    }
}

fn compress_line(line: &[u8], bpp: usize, out: &mut Vec<u8>) {
    let pixels = line.len() / bpp;
    let pixel = |i: usize| &line[i * bpp..(i + 1) * bpp];
    let mut i = 0;
    while i < pixels {
        if i + 1 == pixels {
            out.push(0);
            out.extend_from_slice(pixel(i));
            i += 1;
        } else if pixel(i) == pixel(i + 1) {
            let mut count = 2;
            while count < 128 && i + count < pixels && pixel(i + count) == pixel(i) {
                count += 1;
            }
            out.push((count - 1) as u8);
            out.extend_from_slice(pixel(i));
            i += count;
        } else {
            // Literal pixels until two equal ones start a run (or 128).
            let mut count = 1;
            while count < 128
                && i + count < pixels
                && !(i + count + 1 < pixels && pixel(i + count) == pixel(i + count + 1))
            {
                count += 1;
            }
            if count == 1 {
                out.push(0);
            } else {
                out.push((257 - count) as u8);
            }
            out.extend_from_slice(&line[i * bpp..(i + count) * bpp]);
            i += count;
        }
    }
}

/// PWG raster: `RaS2`, then each page's 1796-byte header and compressed lines.
pub mod pwg {
    use super::{Channels, Page, compress};

    pub const SYNC: &[u8; 4] = b"RaS2";
    pub const HEADER_LENGTH: usize = 1796;

    /// Starts a document.
    pub fn start() -> Vec<u8> {
        SYNC.to_vec()
    }

    /// Appends a page. `total_pages` goes in every page header (0 if unknown).
    pub fn write_page(out: &mut Vec<u8>, page: &Page<'_>, total_pages: u32) {
        page.check();
        out.extend_from_slice(&header(page, total_pages));
        compress(page, out);
    }

    /// The page header: the CUPS v2 page header layout with the fields PWG 5102.4 uses.
    pub fn header(page: &Page<'_>, total_pages: u32) -> Vec<u8> {
        let mut h = vec![0u8; HEADER_LENGTH];
        let mut put =
            |offset: usize, value: u32| h[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
        let (w_pt, h_pt) = page.size_points();
        let (bits_per_pixel, color_space, colors) = match page.channels {
            Channels::Gray => (8, 18, 1), // sGray
            Channels::Rgb => (24, 19, 3), // sRGB
        };
        put(276, page.dpi); // HWResolution
        put(280, page.dpi);
        put(340, 1); // NumCopies
        put(352, w_pt); // PageSize
        put(356, h_pt);
        put(372, page.width);
        put(376, page.height);
        put(384, 8); // BitsPerColor
        put(388, bits_per_pixel);
        put(392, page.bytes_per_line() as u32);
        put(396, 0); // ColorOrder: chunky
        put(400, color_space);
        put(420, colors);
        put(452, total_pages);
        put(456, 1); // CrossFeedTransform
        put(460, 1); // FeedTransform
        put(472, page.width); // ImageBoxRight
        put(476, page.height); // ImageBoxBottom
        put(480, 0x00FF_FFFF); // AlternatePrimary
        h[..9].copy_from_slice(b"PwgRaster");
        if let Some(name) = page_size_name(w_pt, h_pt) {
            h[1732..1732 + name.len()].copy_from_slice(name.as_bytes());
        }
        h
    }

    /// The PWG media name for common sizes, within 2 points either way.
    fn page_size_name(w: u32, h: u32) -> Option<&'static str> {
        const SIZES: [(&str, u32, u32); 4] = [
            ("na_letter_8.5x11in", 612, 792),
            ("na_legal_8.5x14in", 612, 1008),
            ("iso_a4_210x297mm", 595, 842),
            ("iso_a5_148x210mm", 420, 595),
        ];
        SIZES
            .iter()
            .find(|(_, sw, sh)| w.abs_diff(*sw) <= 2 && h.abs_diff(*sh) <= 2)
            .map(|(name, ..)| *name)
    }
}

/// Apple raster: `UNIRAST\0` and a page count, then each page's 32-byte header and compressed lines.
pub mod urf {
    use super::{Channels, Page, compress};

    pub const MAGIC: &[u8; 8] = b"UNIRAST\0";
    pub const HEADER_LENGTH: usize = 32;

    /// Starts a document of `pages` pages.
    pub fn start(pages: u32) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&pages.to_be_bytes());
        out
    }

    pub fn write_page(out: &mut Vec<u8>, page: &Page<'_>) {
        page.check();
        out.extend_from_slice(&header(page));
        compress(page, out);
    }

    /// Bits per pixel, color space (0 sGray, 1 sRGB), duplex (1 one-sided),
    /// quality (4 normal), then width, height and resolution at 12, 16, 20.
    pub fn header(page: &Page<'_>) -> [u8; HEADER_LENGTH] {
        let mut h = [0u8; HEADER_LENGTH];
        (h[0], h[1]) = match page.channels {
            Channels::Gray => (8, 0),
            Channels::Rgb => (24, 1),
        };
        h[2] = 1;
        h[3] = 4;
        h[12..16].copy_from_slice(&page.width.to_be_bytes());
        h[16..20].copy_from_slice(&page.height.to_be_bytes());
        h[20..24].copy_from_slice(&page.dpi.to_be_bytes());
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Undoes [`compress`] for one page.
    fn decompress(mut data: &[u8], width: usize, height: usize, bpp: usize) -> (Vec<u8>, usize) {
        let start = data.len();
        let mut out = Vec::new();
        let line_length = width * bpp;
        while out.len() < line_length * height {
            let repeat = data[0] as usize + 1;
            data = &data[1..];
            let mut line = Vec::with_capacity(line_length);
            while line.len() < line_length {
                let c = data[0];
                data = &data[1..];
                if c <= 127 {
                    let px = &data[..bpp];
                    for _ in 0..=c {
                        line.extend_from_slice(px);
                    }
                    data = &data[bpp..];
                } else {
                    let n = 257 - c as usize;
                    line.extend_from_slice(&data[..n * bpp]);
                    data = &data[n * bpp..];
                }
            }
            assert_eq!(line.len(), line_length, "a line overflows");
            for _ in 0..repeat {
                out.extend_from_slice(&line);
            }
        }
        (out, start - data.len())
    }

    fn sample(width: u32, height: u32, channels: Channels) -> Vec<u8> {
        let bpp = channels.bytes_per_pixel();
        let mut pixels = vec![255u8; width as usize * height as usize * bpp];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let i = (y * width as usize + x) * bpp;
                // white margins, a black bar, a gradient and noise
                let v = match (x, y) {
                    (_, y) if y < 3 => 255,
                    (x, _) if x < 5 => 0,
                    (x, y) if y % 7 == 0 => (x * 37 % 251) as u8,
                    (x, _) => (x % 256) as u8,
                };
                for c in 0..bpp {
                    pixels[i + c] = v.wrapping_add(c as u8 * 40);
                }
            }
        }
        pixels
    }

    #[test]
    fn compression_round_trips() {
        for channels in [Channels::Gray, Channels::Rgb] {
            for (w, h) in [(1, 1), (2, 1), (3, 300), (129, 5), (300, 40), (1000, 3)] {
                let pixels = sample(w, h, channels);
                let page = Page {
                    width: w,
                    height: h,
                    dpi: 300,
                    channels,
                    pixels: &pixels,
                };
                let mut out = Vec::new();
                compress(&page, &mut out);
                let (back, used) =
                    decompress(&out, w as usize, h as usize, channels.bytes_per_pixel());
                assert_eq!(used, out.len(), "{w}x{h} {channels:?}: trailing bytes");
                assert_eq!(back, pixels, "{w}x{h} {channels:?}");
            }
        }
    }

    #[test]
    fn blank_pages_compress_to_almost_nothing() {
        let pixels = vec![255u8; 2550 * 3300];
        let page = Page {
            width: 2550,
            height: 3300,
            dpi: 300,
            channels: Channels::Gray,
            pixels: &pixels,
        };
        let mut out = Vec::new();
        compress(&page, &mut out);
        // 13 groups of 256 lines (and one of 228), each line 20 runs of 128 pixels (and one of 118)
        assert!(out.len() < 14 * (1 + 20 * 2 + 2), "{} bytes", out.len());
    }

    #[test]
    fn pwg_header_fields() {
        let pixels = vec![255u8; 2550 * 3300];
        let page = Page {
            width: 2550,
            height: 3300,
            dpi: 300,
            channels: Channels::Gray,
            pixels: &pixels,
        };
        let h = pwg::header(&page, 2);
        let at = |o: usize| u32::from_be_bytes(h[o..o + 4].try_into().unwrap());
        assert_eq!(h.len(), 1796);
        assert_eq!(&h[..10], b"PwgRaster\0");
        assert_eq!((at(276), at(280)), (300, 300));
        assert_eq!((at(352), at(356)), (612, 792));
        assert_eq!(
            (at(372), at(376), at(388), at(392), at(400), at(420)),
            (2550, 3300, 8, 2550, 18, 1)
        );
        assert_eq!(at(452), 2);
        assert_eq!(&h[1732..1750], b"na_letter_8.5x11in");
        let mut doc = pwg::start();
        pwg::write_page(&mut doc, &page, 2);
        assert_eq!(&doc[..4], b"RaS2");
    }

    #[test]
    fn urf_header_fields() {
        let pixels = vec![0u8; 10 * 2 * 3];
        let page = Page {
            width: 10,
            height: 2,
            dpi: 600,
            channels: Channels::Rgb,
            pixels: &pixels,
        };
        let h = urf::header(&page);
        assert_eq!(&h[..4], &[24, 1, 1, 4]);
        assert_eq!(&h[12..24], &[0, 0, 0, 10, 0, 0, 0, 2, 0, 0, 2, 88]);
        let doc = urf::start(3);
        assert_eq!(doc, b"UNIRAST\0\0\0\0\x03");
    }
}
