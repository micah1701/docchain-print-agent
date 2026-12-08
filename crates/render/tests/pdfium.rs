//! Renders a real PDF with the pdfium in `pdfium/` (scripts/fetch-pdfium.ps1).

use docchain_raster::Channels;
use docchain_render::testing::sample_pdf;
use docchain_render::{RasterFormat, RasterKind, Renderer};
use std::path::PathBuf;
use std::sync::OnceLock;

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
