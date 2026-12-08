//! Prints through the real Windows spooler to "Microsoft Print to PDF",
//! saving to a temporary file, then reads that PDF back with pdfium. Skipped
//! (with a note) where that printer is not installed.
#![cfg(windows)]

use std::path::PathBuf;
use std::sync::OnceLock;

use docchain_raster::Channels;
use docchain_render::testing::sample_pdf;
use docchain_render::{RasterFormat, RasterKind, Renderer};
use docchain_spooler::{JobState, PrintOptions, SpoolError, print_pdf, printer, printers};

const PDF_PRINTER: &str = "Microsoft Print to PDF";

/// pdfium binds once per process, so every test shares one renderer.
fn renderer() -> &'static Renderer {
    static RENDERER: OnceLock<Renderer> = OnceLock::new();
    RENDERER.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../pdfium");
        Renderer::load(&dir).unwrap_or_else(|e| panic!("{e} (run scripts/fetch-pdfium.ps1)"))
    })
}

fn have_pdf_printer() -> bool {
    // A CI machine may have the Print Spooler service stopped.
    let found = match printers() {
        Ok(list) => list.iter().any(|q| q.name == PDF_PRINTER),
        Err(e) => {
            eprintln!("skipped: the printers could not be listed: {e}");
            return false;
        }
    };
    if !found {
        eprintln!("skipped: {PDF_PRINTER:?} is not installed");
    }
    found
}

#[test]
fn prints_every_page_and_follows_the_job() {
    if !have_pdf_printer() {
        return;
    }
    let renderer = renderer();
    let out = std::env::temp_dir().join(format!("docchain-spooler-{}.pdf", std::process::id()));
    let _ = std::fs::remove_file(&out);

    let job = print_pdf(
        renderer,
        PDF_PRINTER,
        &sample_pdf(),
        &PrintOptions {
            title: "Doc Chain spooler test",
            color: true,
            output: Some(&out),
        },
    )
    .expect("the job is spooled");
    assert!(job > 0);

    // The spooler writes the file after EndDoc; wait for it.
    let mut printed = Vec::new();
    for _ in 0..100 {
        if let Ok(bytes) = std::fs::read(&out)
            && bytes.ends_with(b"%%EOF\n")
                | bytes.ends_with(b"%%EOF\r\n")
                | bytes.ends_with(b"%%EOF")
        {
            printed = bytes;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let state = docchain_spooler::job(PDF_PRINTER, job).expect("the job is checked");
    assert!(
        matches!(
            state,
            JobState::Gone | JobState::Printed | JobState::Pending { .. }
        ),
        "{state:?}"
    );
    let _ = std::fs::remove_file(&out);
    assert!(
        !printed.is_empty(),
        "no PDF was written to {}",
        out.display()
    );

    assert_eq!(renderer.page_count(&printed).unwrap(), 2);
    // Page 1 still has its 1-inch square at the top left, and page 2 is blank.
    let raster = renderer
        .to_raster(
            &printed,
            RasterFormat {
                kind: RasterKind::Urf,
                dpi: 72,
                channels: Channels::Gray,
            },
        )
        .unwrap();
    let pages = urf_pages(&raster);
    assert_eq!(pages.len(), 2);
    let (w, h, pixels) = &pages[0];
    let at = |x: usize, y: usize| pixels[y * *w as usize + x];
    assert!(at(36, 36) < 160, "the square is missing: {}", at(36, 36));
    assert!(at(*w as usize / 2, *h as usize / 2) > 240);
    assert!(pages[1].2.iter().all(|&p| p > 240));
}

#[test]
fn names_a_missing_printer() {
    if let Err(e) = printers() {
        eprintln!("skipped: the printers could not be listed: {e}");
        return;
    }
    let error = printer("No such printer, Doc Chain test").unwrap_err();
    assert!(matches!(error, SpoolError::NotFound(_)), "{error}");
}

#[test]
fn refuses_a_printer_that_saves_to_a_file_without_an_output() {
    if !have_pdf_printer() {
        return;
    }
    let port = printer(PDF_PRINTER).unwrap().port.unwrap_or_default();
    if !docchain_spooler::prints_to_file(&port) {
        eprintln!("skipped: {PDF_PRINTER:?} is on port {port}");
        return;
    }
    let error = print_pdf(
        renderer(),
        PDF_PRINTER,
        &sample_pdf(),
        &PrintOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(error, SpoolError::PrintsToFile { .. }), "{error}");
}

/// Decodes a gray URF document into (width, height, pixels) per page.
fn urf_pages(data: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
    assert_eq!(&data[..8], b"UNIRAST\0");
    let mut at = 12;
    let mut pages = Vec::new();
    while at < data.len() {
        let header = &data[at..at + 32];
        let width = u32::from_be_bytes(header[12..16].try_into().unwrap());
        let height = u32::from_be_bytes(header[16..20].try_into().unwrap());
        at += 32;
        let mut pixels = Vec::with_capacity((width * height) as usize);
        let mut rows = 0;
        while rows < height {
            let repeat = data[at] as u32 + 1;
            at += 1;
            let mut line = Vec::with_capacity(width as usize);
            while line.len() < width as usize {
                let n = data[at];
                at += 1;
                if n <= 127 {
                    let v = data[at];
                    at += 1;
                    line.extend(std::iter::repeat_n(v, n as usize + 1));
                } else if n == 128 {
                    line.resize(width as usize, 255);
                } else {
                    let count = 257 - n as usize;
                    line.extend_from_slice(&data[at..at + count]);
                    at += count;
                }
            }
            for _ in 0..repeat {
                pixels.extend_from_slice(&line);
            }
            rows += repeat;
        }
        pages.push((width, height, pixels));
    }
    pages
}
