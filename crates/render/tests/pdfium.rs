//! Renders a real PDF with the pdfium in `pdfium/` (scripts/fetch-pdfium.ps1).

use docchain_raster::Channels;
use docchain_render::{RasterFormat, RasterKind, Renderer};
use std::path::PathBuf;
use std::sync::OnceLock;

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

fn renderer() -> &'static Renderer {
    static RENDERER: OnceLock<Renderer> = OnceLock::new();
    RENDERER.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../pdfium");
        Renderer::load(&dir).unwrap_or_else(|e| panic!("{e} (run scripts/fetch-pdfium.ps1)"))
    })
}

#[test]
fn counts_pages() {
    assert_eq!(renderer().page_count(&sample_pdf()).unwrap(), 2);
}

#[test]
fn renders_pwg_raster_at_the_page_size() {
    let out = renderer()
        .to_raster(
            &sample_pdf(),
            RasterFormat {
                kind: RasterKind::Pwg,
                dpi: 100,
                channels: Channels::Gray,
            },
        )
        .unwrap();
    assert_eq!(&out[..4], b"RaS2");
    let header = &out[4..4 + 1796];
    let at = |o: usize| u32::from_be_bytes(header[o..o + 4].try_into().unwrap());
    assert_eq!((at(372), at(376)), (850, 1100), "8.5x11in at 100 dpi");
    assert_eq!(at(452), 2);
    // First line group: the square makes the top 100 lines (give or take an
    // antialiased edge) start with a run of about 100 pixels of red's luma (76).
    let data = &out[4 + 1796..];
    assert!(
        (98..=101).contains(&data[0]),
        "about 100 identical lines, got {}",
        data[0] as u32 + 1
    );
    assert!(
        (97..=100).contains(&data[1]) && data[2] == 76,
        "a run of about 100 red pixels in gray: {:?}",
        &data[..3]
    );
}

#[test]
fn renders_urf_in_color() {
    let out = renderer()
        .to_raster(
            &sample_pdf(),
            RasterFormat {
                kind: RasterKind::Urf,
                dpi: 72,
                channels: Channels::Rgb,
            },
        )
        .unwrap();
    assert_eq!(&out[..12], b"UNIRAST\0\0\0\0\x02");
    assert_eq!(&out[12..16], &[24, 1, 1, 4]);
    // First line of page 1: a run of red pixels, in R, G, B order.
    let data = &out[12 + 32..];
    assert!(data[1] >= 60, "a run of red pixels: {:?}", &data[..5]);
    assert_eq!(&data[2..5], &[255, 0, 0], "sRGB order");
}

#[test]
fn refuses_what_is_not_a_pdf() {
    assert!(renderer().page_count(b"not a pdf").is_err());
}
