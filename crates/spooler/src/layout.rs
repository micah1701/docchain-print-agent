//! Where a PDF page goes on the printer's sheet. Pure arithmetic, so it is
//! tested everywhere; the Windows module feeds it `GetDeviceCaps` values.

/// The highest resolution a page is rendered at; above it the bitmaps grow
/// large and slow for no visible gain on office printers.
pub const MAX_DPI: i32 = 600;

/// The printer's page, in device units, as `GetDeviceCaps` gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Device {
    /// HORZRES, VERTRES: the printable area.
    pub printable_width: i32,
    pub printable_height: i32,
    /// LOGPIXELSX, LOGPIXELSY.
    pub dpi_x: i32,
    pub dpi_y: i32,
    /// PHYSICALWIDTH, PHYSICALHEIGHT: the whole sheet (0 when unknown).
    pub paper_width: i32,
    pub paper_height: i32,
    /// PHYSICALOFFSETX, PHYSICALOFFSETY: the printable area's top-left corner on the sheet.
    pub offset_x: i32,
    pub offset_y: i32,
}

/// How to draw one page: render a bitmap this size (after any turn), then
/// stretch it into this rectangle of the printable area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// Turn the page a quarter turn clockwise (a landscape page on portrait paper, or the reverse).
    pub rotate: bool,
    pub bitmap_width: u32,
    pub bitmap_height: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Places a page `width_points` by `height_points` (1/72 inch): turned to
/// match the paper, shrunk to fit the printable area but never enlarged,
/// and centred on the sheet as far as the printable area allows.
pub fn place(width_points: f32, height_points: f32, device: &Device) -> Placement {
    let dpi_x = device.dpi_x.max(1) as f32;
    let dpi_y = device.dpi_y.max(1) as f32;
    let area_w = device.printable_width.max(1) as f32 / dpi_x;
    let area_h = device.printable_height.max(1) as f32 / dpi_y;

    let landscape_page = width_points > height_points;
    let landscape_area = area_w > area_h;
    let rotate = landscape_page != landscape_area && width_points != height_points;
    let (page_w, page_h) = if rotate {
        (height_points / 72.0, width_points / 72.0)
    } else {
        (width_points / 72.0, height_points / 72.0)
    };
    let (page_w, page_h) = (page_w.max(0.01), page_h.max(0.01));
    let scale = 1f32.min(area_w / page_w).min(area_h / page_h);
    let (out_w, out_h) = (page_w * scale, page_h * scale);

    let width = ((out_w * dpi_x).round() as i32).clamp(1, device.printable_width.max(1));
    let height = ((out_h * dpi_y).round() as i32).clamp(1, device.printable_height.max(1));
    let centre = |paper: i32, printable: i32, offset: i32, size: i32| {
        let paper = if paper > 0 {
            paper
        } else {
            printable + 2 * offset
        };
        ((paper - size) / 2 - offset).clamp(0, (printable - size).max(0))
    };
    let x = centre(
        device.paper_width,
        device.printable_width,
        device.offset_x,
        width,
    );
    let y = centre(
        device.paper_height,
        device.printable_height,
        device.offset_y,
        height,
    );

    let render_x = device.dpi_x.clamp(1, MAX_DPI) as f32;
    let render_y = device.dpi_y.clamp(1, MAX_DPI) as f32;
    Placement {
        rotate,
        bitmap_width: ((out_w * render_x).round() as u32).max(1),
        bitmap_height: ((out_h * render_y).round() as u32).max(1),
        x,
        y,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// US Letter at 600 dpi with quarter-inch margins.
    const LETTER_600: Device = Device {
        printable_width: 4800,
        printable_height: 6300,
        dpi_x: 600,
        dpi_y: 600,
        paper_width: 5100,
        paper_height: 6600,
        offset_x: 150,
        offset_y: 150,
    };

    #[test]
    fn a_page_that_fits_keeps_its_size_and_is_centred_on_the_sheet() {
        // An upright 4 x 6 inch page.
        let p = place(288.0, 432.0, &LETTER_600);
        assert!(!p.rotate);
        assert_eq!((p.width, p.height), (2400, 3600));
        // Sheet centre minus the margin: (5100 - 2400) / 2 - 150.
        assert_eq!((p.x, p.y), (1200, 1350));
        assert_eq!((p.bitmap_width, p.bitmap_height), (2400, 3600));
    }

    #[test]
    fn a_full_letter_page_shrinks_into_the_printable_area() {
        let p = place(612.0, 792.0, &LETTER_600);
        assert!(!p.rotate);
        // Limited by width: 8 / 8.5 of the page.
        assert_eq!(p.width, 4800);
        assert_eq!(p.height, (11.0 * 8.0 / 8.5 * 600.0f32).round() as i32);
        assert_eq!(p.x, 0);
        assert_eq!(p.y, (6300 - p.height) / 2);
    }

    #[test]
    fn a_landscape_page_turns_onto_portrait_paper() {
        let p = place(792.0, 612.0, &LETTER_600);
        assert!(p.rotate);
        assert!(p.height > p.width, "{p:?}");
        assert_eq!(p.width, 4800);
    }

    #[test]
    fn renders_at_most_600_dpi_and_stretches_to_the_device() {
        let device = Device {
            printable_width: 9600,
            printable_height: 12600,
            dpi_x: 1200,
            dpi_y: 1200,
            paper_width: 10200,
            paper_height: 13200,
            offset_x: 300,
            offset_y: 300,
        };
        let p = place(288.0, 432.0, &device);
        assert_eq!((p.width, p.height), (4800, 7200));
        assert_eq!((p.bitmap_width, p.bitmap_height), (2400, 3600));
    }

    #[test]
    fn handles_unequal_resolutions_and_an_unknown_sheet() {
        let device = Device {
            printable_width: 2400,
            printable_height: 1650,
            dpi_x: 300,
            dpi_y: 150,
            paper_width: 0,
            paper_height: 0,
            offset_x: 0,
            offset_y: 0,
        };
        let p = place(576.0, 792.0, &device);
        assert!(!p.rotate);
        // 8 x 11 inches, exactly the printable area.
        assert_eq!((p.width, p.height, p.x, p.y), (2400, 1650, 0, 0));
        assert_eq!((p.bitmap_width, p.bitmap_height), (2400, 1650));
    }
}
