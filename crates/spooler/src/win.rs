//! The Win32 side: winspool for printers and jobs, GDI for drawing pages.
//! Every handle is held by a guard that releases it on drop, so an error
//! part way through a job aborts the document instead of leaking it.
#![allow(unsafe_code)]

use std::cell::Cell;

use docchain_render::{PageTarget, Renderer};
use windows::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_INVALID_PRINTER_NAME, GetLastError,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDCW, DEVMODEW, DIB_RGB_COLORS, DM_COLOR,
    DM_IN_BUFFER, DM_OUT_BUFFER, DMCOLOR_COLOR, DMCOLOR_MONOCHROME, DeleteDC,
    GET_DEVICE_CAPS_INDEX, GetDeviceCaps, HALFTONE, HDC, HORZRES, LOGPIXELSX, LOGPIXELSY,
    PHYSICALHEIGHT, PHYSICALOFFSETX, PHYSICALOFFSETY, PHYSICALWIDTH, SRCCOPY, SetBrushOrgEx,
    SetStretchBltMode, StretchDIBits, VERTRES,
};
use windows::Win32::Graphics::Printing::{
    ClosePrinter, DocumentPropertiesW, EnumPrintersW, GetJobW, GetPrinterW, JOB_INFO_1W,
    OpenPrinterW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_HANDLE, PRINTER_INFO_2W,
};
use windows::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
use windows::core::{PCWSTR, PWSTR, w};

use crate::layout::{self, Device};
use crate::{
    JobState, PrintOptions, QueueInfo, SpoolError, job_state, job_state_on, prints_to_file,
    queue_state,
};

/// A NUL-terminated UTF-16 copy of `s`.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read(p: PWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: winspool fills these with NUL-terminated strings inside the buffer it was given.
    unsafe { p.to_string() }.ok().filter(|s| !s.is_empty())
}

fn failed(action: &'static str, error: impl std::fmt::Display) -> SpoolError {
    SpoolError::Windows {
        action,
        reason: error.to_string(),
    }
}

fn last_error(action: &'static str) -> SpoolError {
    failed(action, windows::core::Error::from_thread())
}

/// A zeroed buffer aligned for the structures winspool writes into it.
fn buffer(bytes: u32) -> Vec<u64> {
    vec![0u64; (bytes as usize).div_ceil(8).max(1)]
}

fn as_bytes(buf: &mut [u64]) -> &mut [u8] {
    // SAFETY: u64 has no invalid bit patterns and u8 has alignment 1.
    unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 8) }
}

struct Printer {
    handle: PRINTER_HANDLE,
    name: Vec<u16>,
}

impl Printer {
    fn open(name: &str) -> Result<Self, SpoolError> {
        let wname = wide(name);
        let mut handle = PRINTER_HANDLE::default();
        // SAFETY: `wname` is NUL-terminated and outlives the call.
        match unsafe { OpenPrinterW(PCWSTR(wname.as_ptr()), &mut handle, None) } {
            Ok(()) => Ok(Self {
                handle,
                name: wname,
            }),
            Err(e) if e.code() == ERROR_INVALID_PRINTER_NAME.to_hresult() => {
                Err(SpoolError::NotFound(name.to_owned()))
            }
            Err(e) => Err(failed("open the printer", e)),
        }
    }

    fn info(&self, name: &str) -> Result<QueueInfo, SpoolError> {
        let mut needed = 0u32;
        // SAFETY: a size query, with no buffer.
        let _ = unsafe { GetPrinterW(self.handle, 2, None, &mut needed) };
        if needed == 0 {
            return Err(last_error("read the printer's details"));
        }
        let mut buf = buffer(needed);
        // SAFETY: the buffer is `needed` bytes or more and aligned for PRINTER_INFO_2W.
        unsafe { GetPrinterW(self.handle, 2, Some(as_bytes(&mut buf)), &mut needed) }
            .map_err(|e| failed("read the printer's details", e))?;
        // SAFETY: on success the buffer starts with one PRINTER_INFO_2W.
        let info = unsafe { &*buf.as_ptr().cast::<PRINTER_INFO_2W>() };
        Ok(describe(info).unwrap_or_else(|| QueueInfo {
            name: name.to_owned(),
            driver: None,
            port: None,
            state: queue_state(info.Status, info.Attributes),
        }))
    }

    /// `PRINTER_INFO_2`'s `Status` bits.
    fn raw_status(&self) -> Option<u32> {
        let mut needed = 0u32;
        // SAFETY: a size query, with no buffer.
        let _ = unsafe { GetPrinterW(self.handle, 2, None, &mut needed) };
        if needed == 0 {
            return None;
        }
        let mut buf = buffer(needed);
        // SAFETY: the buffer is `needed` bytes or more and aligned for PRINTER_INFO_2W.
        unsafe { GetPrinterW(self.handle, 2, Some(as_bytes(&mut buf)), &mut needed) }.ok()?;
        // SAFETY: on success the buffer starts with one PRINTER_INFO_2W.
        Some(unsafe { &*buf.as_ptr().cast::<PRINTER_INFO_2W>() }.Status)
    }

    /// The printer's default settings with color set as asked.
    fn devmode(&self, color: bool) -> Result<Vec<u64>, SpoolError> {
        let name = PCWSTR(self.name.as_ptr());
        // SAFETY: a size query.
        let size = unsafe { DocumentPropertiesW(None, self.handle, name, None, None, 0) };
        if size <= 0 {
            return Err(last_error("read the printer's settings"));
        }
        let mut buf = buffer(size as u32);
        let devmode = buf.as_mut_ptr().cast::<DEVMODEW>();
        // SAFETY: the buffer is the size the driver asked for and aligned for DEVMODEW.
        let got = unsafe {
            DocumentPropertiesW(
                None,
                self.handle,
                name,
                Some(devmode),
                None,
                DM_OUT_BUFFER.0,
            )
        };
        if got < 0 {
            return Err(last_error("read the printer's settings"));
        }
        // SAFETY: the driver filled in a DEVMODEW at the start of the buffer.
        unsafe {
            (*devmode).dmFields |= DM_COLOR;
            (*devmode).dmColor = if color {
                DMCOLOR_COLOR
            } else {
                DMCOLOR_MONOCHROME
            };
        }
        // Let the driver merge the change into its private part of the settings.
        // SAFETY: in and out are the same valid buffer, as the documentation allows.
        let merged = unsafe {
            DocumentPropertiesW(
                None,
                self.handle,
                name,
                Some(devmode),
                Some(devmode.cast_const()),
                DM_IN_BUFFER.0 | DM_OUT_BUFFER.0,
            )
        };
        if merged < 0 {
            return Err(last_error("apply the printer's settings"));
        }
        Ok(buf)
    }
}

impl Drop for Printer {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenPrinterW and is closed once.
        let _ = unsafe { ClosePrinter(self.handle) };
    }
}

fn describe(info: &PRINTER_INFO_2W) -> Option<QueueInfo> {
    Some(QueueInfo {
        name: read(info.pPrinterName)?,
        driver: read(info.pDriverName),
        port: read(info.pPortName),
        state: queue_state(info.Status, info.Attributes),
    })
}

pub fn printers() -> Result<Vec<QueueInfo>, SpoolError> {
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let (mut needed, mut count) = (0u32, 0u32);
    // SAFETY: a size query.
    let first = unsafe { EnumPrintersW(flags, PCWSTR::null(), 2, None, &mut needed, &mut count) };
    if needed == 0 {
        return match first {
            Ok(()) => Ok(Vec::new()),
            Err(e) => Err(failed("list the printers", e)),
        };
    }
    let mut buf = buffer(needed);
    // SAFETY: the buffer is `needed` bytes or more and aligned for PRINTER_INFO_2W.
    unsafe {
        EnumPrintersW(
            flags,
            PCWSTR::null(),
            2,
            Some(as_bytes(&mut buf)),
            &mut needed,
            &mut count,
        )
    }
    .map_err(|e| failed("list the printers", e))?;
    // SAFETY: on success the buffer starts with `count` PRINTER_INFO_2W.
    let infos = unsafe {
        std::slice::from_raw_parts(buf.as_ptr().cast::<PRINTER_INFO_2W>(), count as usize)
    };
    let mut list: Vec<QueueInfo> = infos.iter().filter_map(describe).collect();
    list.sort_by_key(|q| q.name.to_lowercase());
    Ok(list)
}

pub fn printer(name: &str) -> Result<QueueInfo, SpoolError> {
    Printer::open(name)?.info(name)
}

pub fn job(printer: &str, job_id: u32) -> Result<JobState, SpoolError> {
    let printer = Printer::open(printer)?;
    let mut needed = 0u32;
    // SAFETY: a size query.
    let ok = unsafe { GetJobW(printer.handle, job_id, 1, None, &mut needed) };
    if !ok.as_bool() {
        // SAFETY: reads this thread's last error, set by the call above.
        let error = unsafe { GetLastError() };
        if error == ERROR_INVALID_PARAMETER {
            return Ok(JobState::Gone);
        }
        if error != ERROR_INSUFFICIENT_BUFFER {
            return Err(failed(
                "check the print job",
                windows::core::Error::from(error.to_hresult()),
            ));
        }
    }
    let mut buf = buffer(needed);
    // SAFETY: the buffer is `needed` bytes or more and aligned for JOB_INFO_1W.
    let ok = unsafe {
        GetJobW(
            printer.handle,
            job_id,
            1,
            Some(as_bytes(&mut buf)),
            &mut needed,
        )
    };
    if !ok.as_bool() {
        // SAFETY: as above.
        if unsafe { GetLastError() } == ERROR_INVALID_PARAMETER {
            return Ok(JobState::Gone);
        }
        return Err(last_error("check the print job"));
    }
    // SAFETY: on success the buffer starts with one JOB_INFO_1W.
    let info = unsafe { &*buf.as_ptr().cast::<JOB_INFO_1W>() };
    let (status, text) = (info.Status, read(info.pStatus));
    if !matches!(job_state(status, None), JobState::Pending { .. }) {
        return Ok(job_state(status, text.as_deref()));
    }
    // Stuck or waiting: the printer may say why.
    let printer_status = printer.raw_status().unwrap_or(0);
    Ok(job_state_on(status, text.as_deref(), printer_status))
}

/// A printer device context; aborts an unfinished document and deletes itself on drop.
struct Dc {
    hdc: HDC,
    in_document: bool,
}

impl Dc {
    fn cap(&self, index: GET_DEVICE_CAPS_INDEX) -> i32 {
        // SAFETY: a valid DC.
        unsafe { GetDeviceCaps(Some(self.hdc), index) }
    }

    fn device(&self) -> Device {
        Device {
            printable_width: self.cap(HORZRES),
            printable_height: self.cap(VERTRES),
            dpi_x: self.cap(LOGPIXELSX),
            dpi_y: self.cap(LOGPIXELSY),
            paper_width: self.cap(PHYSICALWIDTH),
            paper_height: self.cap(PHYSICALHEIGHT),
            offset_x: self.cap(PHYSICALOFFSETX),
            offset_y: self.cap(PHYSICALOFFSETY),
        }
    }
}

impl Drop for Dc {
    fn drop(&mut self) {
        // SAFETY: the DC came from CreateDCW and is released once.
        unsafe {
            if self.in_document {
                AbortDoc(self.hdc);
            }
            let _ = DeleteDC(self.hdc);
        }
    }
}

pub fn print_pdf(
    renderer: &Renderer,
    name: &str,
    pdf: &[u8],
    options: &PrintOptions<'_>,
) -> Result<u32, SpoolError> {
    let printer = Printer::open(name)?;
    let info = printer.info(name)?;
    if options.output.is_none()
        && let Some(port) = info.port.as_deref().filter(|p| prints_to_file(p))
    {
        return Err(SpoolError::PrintsToFile {
            printer: name.to_owned(),
            port: port.to_owned(),
        });
    }
    let devmode = printer.devmode(options.color)?;
    // SAFETY: the name is NUL-terminated and the DEVMODE came from this printer's driver.
    let hdc = unsafe {
        CreateDCW(
            w!("WINSPOOL"),
            PCWSTR(printer.name.as_ptr()),
            PCWSTR::null(),
            Some(devmode.as_ptr().cast::<DEVMODEW>()),
        )
    };
    if hdc.is_invalid() {
        return Err(last_error("open the printer for drawing"));
    }
    let mut dc = Dc {
        hdc,
        in_document: false,
    };
    let device = dc.device();
    if device.printable_width <= 0
        || device.printable_height <= 0
        || device.dpi_x <= 0
        || device.dpi_y <= 0
    {
        return Err(failed(
            "measure the page",
            format!("the driver reported {device:?}"),
        ));
    }

    let title = wide(&options.title.chars().take(200).collect::<String>());
    let output = options.output.map(|p| wide(&p.to_string_lossy()));
    let doc = DOCINFOW {
        cbSize: size_of::<DOCINFOW>() as i32,
        lpszDocName: PCWSTR(title.as_ptr()),
        lpszOutput: output
            .as_ref()
            .map_or(PCWSTR::null(), |o| PCWSTR(o.as_ptr())),
        lpszDatatype: PCWSTR::null(),
        fwType: 0,
    };
    // SAFETY: `doc` and the strings it points to outlive the call.
    let job = unsafe { StartDocW(dc.hdc, &doc) };
    if job <= 0 {
        return Err(last_error("start the print job"));
    }
    dc.in_document = true;
    // SAFETY: a valid DC; HALFTONE needs the brush origin reset after it.
    unsafe {
        SetStretchBltMode(dc.hdc, HALFTONE);
        let _ = SetBrushOrgEx(dc.hdc, 0, 0, None);
    }

    let placed = Cell::new(None);
    renderer.for_each_page::<SpoolError>(
        pdf,
        |page| {
            let p = layout::place(page.width_points, page.height_points, &device);
            placed.set(Some(p));
            PageTarget {
                width: p.bitmap_width,
                height: p.bitmap_height,
                rotate: p.rotate,
            }
        },
        |image| {
            let p = placed.get().expect("placed before rendered");
            // A DIB's rows are packed to 4 bytes, which 4-byte pixels already are.
            let packed;
            let bits = if image.stride == image.width as usize * 4 {
                image.bgrx
            } else {
                packed = image
                    .bgrx
                    .chunks(image.stride)
                    .flat_map(|row| &row[..image.width as usize * 4])
                    .copied()
                    .collect::<Vec<u8>>();
                &packed
            };
            let header = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: image.width as i32,
                    // Negative: rows run top to bottom.
                    biHeight: -(image.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: a valid DC inside a document; `bits` holds width * height
            // 32-bit pixels as `header` describes.
            unsafe {
                if StartPage(dc.hdc) <= 0 {
                    return Err(last_error("start a page"));
                }
                let lines = StretchDIBits(
                    dc.hdc,
                    p.x,
                    p.y,
                    p.width,
                    p.height,
                    0,
                    0,
                    image.width as i32,
                    image.height as i32,
                    Some(bits.as_ptr().cast()),
                    &header,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                if lines <= 0 {
                    return Err(last_error("draw a page"));
                }
                if EndPage(dc.hdc) <= 0 {
                    return Err(last_error("finish a page"));
                }
            }
            Ok(())
        },
    )?;
    // SAFETY: a valid DC inside a document.
    if unsafe { EndDoc(dc.hdc) } <= 0 {
        return Err(last_error("finish the print job"));
    }
    dc.in_document = false;
    Ok(job as u32)
}
