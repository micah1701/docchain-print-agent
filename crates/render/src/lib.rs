//! PDF pages to printer raster with pdfium. The agent loads pdfium once
//! (pdfium-render binds the library process-wide) and shares the
//! [`Renderer`]; rendering is blocking, so call it off the async runtime.

use std::path::Path;

use docchain_raster::{Channels, Page, pwg, urf};
use pdfium_render::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RasterKind {
    Pwg,
    Urf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RasterFormat {
    pub kind: RasterKind,
    pub dpi: u32,
    pub channels: Channels,
}

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error(
        "pdfium could not be loaded from {path}: {reason}. Is pdfium.dll installed beside the agent?"
    )]
    Load { path: String, reason: String },
    #[error("The PDF could not be opened: {0}")]
    Open(String),
    #[error("Page {page} could not be rendered: {reason}")]
    Page { page: u32, reason: String },
    #[error("The PDF has no pages")]
    Empty,
}

/// The largest page edge rendered, in pixels (a 600 dpi A3 sheet is about 10 000).
const MAX_EDGE: u32 = 20_000;

pub struct Renderer {
    pdfium: Pdfium,
}

impl Renderer {
    /// Loads `pdfium.dll` (or the platform's name for it) from `dir`.
    pub fn load(dir: &Path) -> Result<Self, RenderError> {
        let path = Pdfium::pdfium_platform_library_name_at_path(dir);
        let bindings = Pdfium::bind_to_library(&path).map_err(|e| RenderError::Load {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        Ok(Self {
            pdfium: Pdfium::new(bindings),
        })
    }

    pub fn page_count(&self, pdf: &[u8]) -> Result<u32, RenderError> {
        let document = self
            .pdfium
            .load_pdf_from_byte_slice(pdf, None)
            .map_err(|e| RenderError::Open(e.to_string()))?;
        Ok(document.pages().len().max(0) as u32)
    }

    /// Renders every page into one PWG raster or URF document. Each page
    /// keeps its own size; white is the background.
    pub fn to_raster(&self, pdf: &[u8], format: RasterFormat) -> Result<Vec<u8>, RenderError> {
        let document = self
            .pdfium
            .load_pdf_from_byte_slice(pdf, None)
            .map_err(|e| RenderError::Open(e.to_string()))?;
        let pages = document.pages();
        let total = pages.len().max(0) as u32;
        if total == 0 {
            return Err(RenderError::Empty);
        }
        let mut out = match format.kind {
            RasterKind::Pwg => pwg::start(),
            RasterKind::Urf => urf::start(total),
        };
        for (index, page) in pages.iter().enumerate() {
            let number = index as u32 + 1;
            let fail = |reason: String| RenderError::Page {
                page: number,
                reason,
            };
            let pixels_for = |points: f32| {
                ((points / 72.0 * format.dpi as f32).round() as u32).clamp(1, MAX_EDGE)
            };
            let (width, height) = (
                pixels_for(page.width().value),
                pixels_for(page.height().value),
            );
            let config = PdfRenderConfig::new()
                .set_target_size(width as Pixels, height as Pixels)
                .set_format(PdfBitmapFormat::BGRx)
                // pdfium-render reverses to RGBx by default; `convert` reads BGRx.
                .set_reverse_byte_order(false)
                .set_clear_color(PdfColor::WHITE)
                .render_form_data(true)
                .render_annotations(true);
            let bitmap = page
                .render_with_config(&config)
                .map_err(|e| fail(e.to_string()))?;
            let (bw, bh) = (bitmap.width() as u32, bitmap.height() as u32);
            let pixels = convert(&bitmap.as_raw_bytes(), bw, bh, format.channels).map_err(fail)?;
            let page = Page {
                width: bw,
                height: bh,
                dpi: format.dpi,
                channels: format.channels,
                pixels: &pixels,
            };
            match format.kind {
                RasterKind::Pwg => pwg::write_page(&mut out, &page, total),
                RasterKind::Urf => urf::write_page(&mut out, &page),
            }
        }
        Ok(out)
    }
}

/// BGRx rows (with any stride padding) to packed sGray or sRGB.
fn convert(raw: &[u8], width: u32, height: u32, channels: Channels) -> Result<Vec<u8>, String> {
    let (w, h) = (width as usize, height as usize);
    if h == 0 || raw.len() < w * 4 * h {
        return Err(format!(
            "pdfium gave {} bytes for a {w}x{h} page",
            raw.len()
        ));
    }
    let stride = raw.len() / h;
    let mut out = Vec::with_capacity(w * h * channels.bytes_per_pixel());
    for row in raw.chunks_exact(stride).take(h) {
        for &[b, g, r, _] in row[..w * 4].as_chunks::<4>().0 {
            let (b, g, r) = (b as u32, g as u32, r as u32);
            match channels {
                // Rec. 601 luma in integers.
                Channels::Gray => out.push(((r * 299 + g * 587 + b * 114 + 500) / 1000) as u8),
                Channels::Rgb => out.extend_from_slice(&[r as u8, g as u8, b as u8]),
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_bgrx_with_padding() {
        // 2x2 page, stride 12 (4 bytes of padding per row)
        let raw = [
            0, 0, 255, 0, 255, 255, 255, 0, 9, 9, 9, 9, //
            255, 0, 0, 0, 0, 0, 0, 0, 9, 9, 9, 9,
        ];
        assert_eq!(
            convert(&raw, 2, 2, Channels::Rgb).unwrap(),
            [255, 0, 0, 255, 255, 255, 0, 0, 255, 0, 0, 0]
        );
        assert_eq!(
            convert(&raw, 2, 2, Channels::Gray).unwrap(),
            [76, 255, 29, 0]
        );
    }
}
