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

    /// Renders each page as a top-down BGRx bitmap and hands it to `visit`.
    /// `size` gets each page's size in points and returns the bitmap size in
    /// pixels and whether to turn the page a quarter turn clockwise (the
    /// returned size is the turned one). White is the background.
    pub fn for_each_page<E: From<RenderError>>(
        &self,
        pdf: &[u8],
        mut size: impl FnMut(PageSize) -> PageTarget,
        mut visit: impl FnMut(PageImage<'_>) -> Result<(), E>,
    ) -> Result<u32, E> {
        let document = self
            .pdfium
            .load_pdf_from_byte_slice(pdf, None)
            .map_err(|e| RenderError::Open(e.to_string()))?;
        let pages = document.pages();
        let total = pages.len().max(0) as u32;
        if total == 0 {
            return Err(RenderError::Empty.into());
        }
        for (index, page) in pages.iter().enumerate() {
            let number = index as u32 + 1;
            let fail = |reason: String| RenderError::Page {
                page: number,
                reason,
            };
            let target = size(PageSize {
                index: index as u32,
                total,
                width_points: page.width().value,
                height_points: page.height().value,
            });
            let (width, height) = (
                target.width.clamp(1, MAX_EDGE),
                target.height.clamp(1, MAX_EDGE),
            );
            // Rendered upright at the turned page's size, then turned here.
            let (render_w, render_h) = if target.rotate {
                (height, width)
            } else {
                (width, height)
            };
            let config = PdfRenderConfig::new()
                .set_target_size(render_w as Pixels, render_h as Pixels)
                .set_format(PdfBitmapFormat::BGRx)
                // pdfium-render reverses to RGBx by default; everything here reads BGRx.
                .set_reverse_byte_order(false)
                .set_clear_color(PdfColor::WHITE)
                .render_form_data(true)
                .render_annotations(true);
            let bitmap = page
                .render_with_config(&config)
                .map_err(|e| fail(e.to_string()))?;
            let (bw, bh) = (bitmap.width() as u32, bitmap.height() as u32);
            let raw = bitmap.as_raw_bytes();
            let stride = if bh == 0 { 0 } else { raw.len() / bh as usize };
            if stride < bw as usize * 4 {
                return Err(fail(format!(
                    "pdfium gave {} bytes for a {bw}x{bh} page",
                    raw.len()
                ))
                .into());
            }
            if target.rotate {
                let turned = rotate_clockwise(&raw, bw, bh, stride);
                visit(PageImage {
                    index: index as u32,
                    width: bh,
                    height: bw,
                    stride: bh as usize * 4,
                    bgrx: &turned,
                })?;
            } else {
                visit(PageImage {
                    index: index as u32,
                    width: bw,
                    height: bh,
                    stride,
                    bgrx: &raw,
                })?;
            }
        }
        Ok(total)
    }

    /// Renders every page into one PWG raster or URF document. Each page
    /// keeps its own size; white is the background.
    pub fn to_raster(&self, pdf: &[u8], format: RasterFormat) -> Result<Vec<u8>, RenderError> {
        let pixels_for = |points: f32| (points / 72.0 * format.dpi as f32).round() as u32;
        let total = std::cell::Cell::new(0u32);
        let mut out: Option<Vec<u8>> = None;
        self.for_each_page(
            pdf,
            |page| {
                total.set(page.total);
                PageTarget {
                    width: pixels_for(page.width_points),
                    height: pixels_for(page.height_points),
                    rotate: false,
                }
            },
            |image| {
                let total = total.get();
                let out = out.get_or_insert_with(|| match format.kind {
                    RasterKind::Pwg => pwg::start(),
                    RasterKind::Urf => urf::start(total),
                });
                let pixels = convert(
                    image.bgrx,
                    image.width,
                    image.height,
                    image.stride,
                    format.channels,
                )
                .map_err(|reason| RenderError::Page {
                    page: image.index + 1,
                    reason,
                })?;
                let page = Page {
                    width: image.width,
                    height: image.height,
                    dpi: format.dpi,
                    channels: format.channels,
                    pixels: &pixels,
                };
                match format.kind {
                    RasterKind::Pwg => pwg::write_page(out, &page, total),
                    RasterKind::Urf => urf::write_page(out, &page),
                }
                Ok::<(), RenderError>(())
            },
        )?;
        out.ok_or(RenderError::Empty)
    }
}

/// A page's size, as [`Renderer::for_each_page`] asks how to render it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    pub index: u32,
    pub total: u32,
    pub width_points: f32,
    pub height_points: f32,
}

/// How to render a page: bitmap size in pixels (after any turn), and whether
/// to turn it a quarter turn clockwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageTarget {
    pub width: u32,
    pub height: u32,
    pub rotate: bool,
}

/// A rendered page: top-down rows of `stride` bytes, 4 bytes per pixel (B, G, R, unused).
pub struct PageImage<'a> {
    pub index: u32,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub bgrx: &'a [u8],
}

/// Turns a BGRx bitmap a quarter turn clockwise (the result is packed, `height * 4` bytes a row).
fn rotate_clockwise(src: &[u8], width: u32, height: u32, stride: usize) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut out = vec![0u8; w * h * 4];
    // Source (x, y) lands at (h - 1 - y, x) in a bitmap h wide.
    for y in 0..h {
        let row = &src[y * stride..y * stride + w * 4];
        for x in 0..w {
            let to = (x * h + (h - 1 - y)) * 4;
            out[to..to + 4].copy_from_slice(&row[x * 4..x * 4 + 4]);
        }
    }
    out
}

/// BGRx rows of `stride` bytes to packed sGray or sRGB.
fn convert(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    channels: Channels,
) -> Result<Vec<u8>, String> {
    let (w, h) = (width as usize, height as usize);
    if h == 0 || stride < w * 4 || raw.len() < stride * (h - 1) + w * 4 {
        return Err(format!(
            "pdfium gave {} bytes for a {w}x{h} page",
            raw.len()
        ));
    }
    let mut out = Vec::with_capacity(w * h * channels.bytes_per_pixel());
    for y in 0..h {
        let row = &raw[y * stride..y * stride + w * 4];
        for &[b, g, r, _] in row.as_chunks::<4>().0 {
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
    fn rotates_a_quarter_turn_clockwise() {
        // 3x2 page:  a b c      turned:  d a
        //            d e f               e b
        //                                f c
        let px = |v: u8| [v, v, v, 0];
        let src: Vec<u8> = [1, 2, 3, 4, 5, 6].iter().flat_map(|&v| px(v)).collect();
        let out = rotate_clockwise(&src, 3, 2, 12);
        let values: Vec<u8> = out.chunks(4).map(|p| p[0]).collect();
        assert_eq!(values, [4, 1, 5, 2, 6, 3]);
    }

    #[test]
    fn converts_bgrx_with_padding() {
        // 2x2 page, stride 12 (4 bytes of padding per row)
        let raw = [
            0, 0, 255, 0, 255, 255, 255, 0, 9, 9, 9, 9, //
            255, 0, 0, 0, 0, 0, 0, 0, 9, 9, 9, 9,
        ];
        assert_eq!(
            convert(&raw, 2, 2, 12, Channels::Rgb).unwrap(),
            [255, 0, 0, 255, 255, 255, 0, 0, 255, 0, 0, 0]
        );
        assert_eq!(
            convert(&raw, 2, 2, 12, Channels::Gray).unwrap(),
            [76, 255, 29, 0]
        );
    }
}

/// Test documents, shared by the crates' tests.
#[doc(hidden)]
pub mod testing {
    /// A two-page letter PDF: page 1 has a red 1-inch square at the top left, page 2 is blank.
    pub fn sample_pdf() -> Vec<u8> {
        let content = b"1 0 0 rg 0 720 72 72 re f";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>".to_string(),
            format!(
                "<< /Length {} >>\nstream\n{}\nendstream",
                content.len(),
                String::from_utf8_lossy(content)
            ),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }
}
