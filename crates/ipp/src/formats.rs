//! Which document format to send: PDF when the printer takes it, otherwise
//! raster pages (PWG raster, then Apple's URF) at a resolution and color
//! space the printer lists. Many home and small-office printers take only
//! raster over IPP, and refuse PDF with status 0x040a.

use crate::{Message, Value, tag};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RasterKind {
    /// PWG 5102.4, `image/pwg-raster` (IPP Everywhere).
    Pwg,
    /// Apple raster, `image/urf` (AirPrint).
    Urf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    /// 8-bit sGray.
    Gray,
    /// 24-bit sRGB.
    Rgb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Raster {
    pub kind: RasterKind,
    pub dpi: u32,
    pub color: ColorMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentFormat {
    Pdf,
    Raster(Raster),
}

impl DocumentFormat {
    pub fn mime_type(&self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Raster(Raster {
                kind: RasterKind::Pwg,
                ..
            }) => "image/pwg-raster",
            Self::Raster(Raster {
                kind: RasterKind::Urf,
                ..
            }) => "image/urf",
        }
    }
}

impl std::fmt::Display for DocumentFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pdf => write!(f, "PDF"),
            Self::Raster(r) => {
                let kind = if r.kind == RasterKind::Pwg {
                    "PWG raster"
                } else {
                    "URF"
                };
                let color = if r.color == ColorMode::Gray {
                    "grayscale"
                } else {
                    "color"
                };
                write!(f, "{kind}, {} dpi, {color}", r.dpi)
            }
        }
    }
}

/// What a printer says about itself (Get-Printer-Attributes).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub make_model: Option<String>,
    /// `printer-state`: 3 idle, 4 processing, 5 stopped.
    pub state: Option<i32>,
    pub state_message: Option<String>,
    pub accepting_jobs: Option<bool>,
    pub formats: Vec<String>,
    /// `urf-supported` keywords, such as `RS300-600`, `W8`, `SRGB24`.
    pub urf: Vec<String>,
    /// `pwg-raster-document-resolution-supported`, in dots per inch (square only).
    pub pwg_resolutions: Vec<u32>,
    /// `pwg-raster-document-type-supported`, such as `sgray_8`, `srgb_8`.
    pub pwg_types: Vec<String>,
    pub color: bool,
}

/// The attributes [`Capabilities`] reads; asked for by name.
pub const REQUESTED: &[&str] = &[
    "printer-make-and-model",
    "printer-state",
    "printer-state-message",
    "printer-is-accepting-jobs",
    "document-format-supported",
    "urf-supported",
    "pwg-raster-document-resolution-supported",
    "pwg-raster-document-type-supported",
    "color-supported",
];

impl Capabilities {
    pub fn from_message(message: &Message) -> Self {
        let p = tag::PRINTER;
        let owned = |values: Vec<&str>| values.into_iter().map(str::to_owned).collect::<Vec<_>>();
        let pwg_resolutions = message
            .values(p, "pwg-raster-document-resolution-supported")
            .iter()
            .filter_map(|v| match v {
                Value::Resolution(x, y, 3) if x == y && *x > 0 => Some(*x as u32),
                Value::Resolution(x, y, 4) if x == y && *x > 0 => {
                    Some((*x as f64 * 2.54).round() as u32)
                }
                _ => None,
            })
            .collect();
        let boolean = |name| match message.values(p, name).first() {
            Some(Value::Boolean(b)) => Some(*b),
            _ => None,
        };
        Self {
            make_model: message.text(p, "printer-make-and-model").map(str::to_owned),
            state: message.int(p, "printer-state"),
            state_message: message
                .text(p, "printer-state-message")
                .filter(|m| !m.is_empty())
                .map(str::to_owned),
            accepting_jobs: boolean("printer-is-accepting-jobs"),
            formats: owned(message.texts(p, "document-format-supported")),
            urf: owned(message.texts(p, "urf-supported")),
            pwg_resolutions,
            pwg_types: owned(message.texts(p, "pwg-raster-document-type-supported")),
            color: boolean("color-supported").unwrap_or(false),
        }
    }

    fn takes(&self, mime: &str) -> bool {
        self.formats.iter().any(|f| f.eq_ignore_ascii_case(mime))
    }

    /// The best format to send: PDF, else PWG raster, else URF. Grayscale
    /// unless `color` is asked for and the printer has it. Errs with what the
    /// printer lists when it takes none of them.
    pub fn choose(&self, color: bool) -> Result<DocumentFormat, String> {
        if self.takes("application/pdf") {
            return Ok(DocumentFormat::Pdf);
        }
        if self.takes("image/pwg-raster") {
            let has = |t: &str| self.pwg_types.iter().any(|x| x == t);
            let mode = match (color && has("srgb_8"), has("sgray_8"), has("srgb_8")) {
                (true, _, _) => Some(ColorMode::Rgb),
                (false, true, _) => Some(ColorMode::Gray),
                (false, false, true) => Some(ColorMode::Rgb),
                _ => None,
            };
            if let (Some(mode), Some(dpi)) = (mode, pick_dpi(&self.pwg_resolutions)) {
                return Ok(DocumentFormat::Raster(Raster {
                    kind: RasterKind::Pwg,
                    dpi,
                    color: mode,
                }));
            }
        }
        if self.takes("image/urf") {
            let has = |space: &str, bits: u32| urf_has(&self.urf, space, bits);
            let mode = if (color || !has("W", 8)) && has("SRGB", 24) {
                ColorMode::Rgb
            } else {
                ColorMode::Gray
            };
            let resolutions: Vec<u32> = self
                .urf
                .iter()
                .filter_map(|k| k.strip_prefix("RS"))
                .flat_map(|list| list.split('-').filter_map(|n| n.parse().ok()))
                .collect();
            let dpi = pick_dpi(&resolutions).unwrap_or(300);
            return Ok(DocumentFormat::Raster(Raster {
                kind: RasterKind::Urf,
                dpi,
                color: mode,
            }));
        }
        let listed = if self.formats.is_empty() {
            "nothing".to_owned()
        } else {
            self.formats.join(", ")
        };
        Err(format!(
            "The printer takes none of PDF, PWG raster or URF over IPP (it lists {listed}); print to it through a Windows printer instead"
        ))
    }
}

/// Whether `urf-supported` offers a color space at a bit depth: `W8`, or a
/// range of depths such as `W8-16` or `SRGB24-48`.
fn urf_has(keywords: &[String], space: &str, bits: u32) -> bool {
    keywords.iter().any(|k| {
        let Some(depths) = k
            .get(..space.len())
            .filter(|p| p.eq_ignore_ascii_case(space))
            .map(|_| &k[space.len()..])
        else {
            return false;
        };
        depths.split('-').any(|d| d.parse() == Ok(bits))
    })
}

/// 300 dpi when offered, else the lowest above it, else the highest below.
fn pick_dpi(offered: &[u32]) -> Option<u32> {
    if offered.contains(&300) {
        return Some(300);
    }
    offered
        .iter()
        .copied()
        .filter(|&d| d > 300)
        .min()
        .or_else(|| offered.iter().copied().max())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(formats: &[&str]) -> Capabilities {
        Capabilities {
            formats: formats.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn prefers_pdf() {
        assert_eq!(
            caps(&["image/urf", "application/pdf"]).choose(false),
            Ok(DocumentFormat::Pdf)
        );
    }

    #[test]
    fn pwg_raster_in_gray_at_300_dpi() {
        let mut c = caps(&["image/pwg-raster", "image/urf"]);
        c.pwg_resolutions = vec![600, 300];
        c.pwg_types = vec!["srgb_8".into(), "sgray_8".into()];
        assert_eq!(
            c.choose(false),
            Ok(DocumentFormat::Raster(Raster {
                kind: RasterKind::Pwg,
                dpi: 300,
                color: ColorMode::Gray
            }))
        );
        assert_eq!(
            c.choose(true),
            Ok(DocumentFormat::Raster(Raster {
                kind: RasterKind::Pwg,
                dpi: 300,
                color: ColorMode::Rgb
            }))
        );
    }

    #[test]
    fn falls_back_to_urf_when_pwg_lists_nothing_usable() {
        let mut c = caps(&["image/pwg-raster", "image/urf"]);
        c.pwg_types = vec!["black_1".into()];
        c.pwg_resolutions = vec![600];
        c.urf = ["V1.4", "CP1", "RS600-1200", "W8", "SRGB24"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            c.choose(false),
            Ok(DocumentFormat::Raster(Raster {
                kind: RasterKind::Urf,
                dpi: 600,
                color: ColorMode::Gray
            }))
        );
    }

    #[test]
    fn urf_without_gray_uses_srgb() {
        let mut c = caps(&["image/urf"]);
        c.urf = ["RS300", "SRGB24"].map(String::from).to_vec();
        assert_eq!(
            c.choose(false),
            Ok(DocumentFormat::Raster(Raster {
                kind: RasterKind::Urf,
                dpi: 300,
                color: ColorMode::Rgb
            }))
        );
    }

    #[test]
    fn says_what_the_printer_lists() {
        let err = caps(&["image/jpeg", "application/octet-stream"])
            .choose(false)
            .unwrap_err();
        assert!(
            err.contains("image/jpeg, application/octet-stream"),
            "{err}"
        );
    }

    #[test]
    fn urf_depth_ranges() {
        let keywords = ["W8-16", "DEVW8-16", "SRGB24-48", "RS300-600"].map(String::from);
        assert!(urf_has(&keywords, "W", 8));
        assert!(urf_has(&keywords, "SRGB", 24));
        assert!(!urf_has(&keywords, "W", 24));
        assert!(!urf_has(&["DEVW8".to_string()], "W", 8));
    }

    #[test]
    fn dpi_choice() {
        assert_eq!(pick_dpi(&[150, 600, 1200]), Some(600));
        assert_eq!(pick_dpi(&[150, 200]), Some(200));
        assert_eq!(pick_dpi(&[]), None);
    }
}
