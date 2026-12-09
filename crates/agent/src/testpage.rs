//! The test page: a one-page PDF the agent writes itself, printed the same
//! way as a Doc Chain job, so a good test page means jobs will print too.

use std::fmt::Write as _;

use docchain_protocol::PrinterConnection;

use crate::agent::AGENT_VERSION;

/// The test page for a printer, as of now on this computer.
pub fn for_printer(name: &str, connection: &PrinterConnection, color: bool) -> Vec<u8> {
    let connection = match connection {
        PrinterConnection::Ipp { uri } => uri.clone(),
        PrinterConnection::Queue { name } => format!("the Windows printer {name:?}"),
    };
    let computer = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "(unknown)".into());
    let now = crate::time::now_iso();
    let when = format!("{} {} UTC", &now[..10], &now[11..16]);
    TestPage {
        printer: name,
        connection: &connection,
        computer: &computer,
        when: &when,
        agent_version: AGENT_VERSION,
        color,
    }
    .pdf()
}

/// The print job's name.
pub const TITLE: &str = "Doc Chain test page";

/// What the page says.
pub struct TestPage<'a> {
    pub printer: &'a str,
    /// How the agent reaches it: an address or a Windows printer.
    pub connection: &'a str,
    pub computer: &'a str,
    /// When, as the reader will see it.
    pub when: &'a str,
    pub agent_version: &'a str,
    pub color: bool,
}

/// US Letter, with everything inside A4 too.
const WIDTH: f32 = 612.0;
const HEIGHT: f32 = 792.0;
const MARGIN: f32 = 36.0;

/// PDF strings in Helvetica's encoding: printable ASCII only, with the
/// three special characters escaped.
fn pdf_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            ' '..='~' => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut cut: String = s.chars().take(max - 3).collect();
        cut.push_str("...");
        cut
    }
}

impl TestPage<'_> {
    fn content(&self) -> String {
        let mut c = String::new();
        let top = HEIGHT - MARGIN;
        // The frame, half an inch in from the edges.
        let _ = writeln!(
            c,
            "0.6 G 1 w {MARGIN} {MARGIN} {} {} re S",
            WIDTH - 2.0 * MARGIN,
            HEIGHT - 2.0 * MARGIN
        );
        // The heading band.
        let _ = writeln!(
            c,
            "0.09 g {MARGIN} {} {} 72 re f",
            top - 72.0,
            WIDTH - 2.0 * MARGIN
        );
        let _ = writeln!(
            c,
            "BT 1 g /F2 24 Tf {} {} Td (Doc Chain test page) Tj ET",
            MARGIN + 24.0,
            top - 44.0
        );
        let _ = writeln!(
            c,
            "BT 0.75 g /F1 11 Tf {} {} Td (Printed by the Doc Chain print agent) Tj ET",
            MARGIN + 24.0,
            top - 62.0
        );

        let x = MARGIN + 24.0;
        let mut y = top - 120.0;
        let _ = writeln!(
            c,
            "BT 0.09 g /F2 14 Tf {x} {y} Td (If you can read this, the agent can print here.) Tj ET"
        );
        y -= 22.0;
        let _ = writeln!(
            c,
            "BT 0.25 g /F1 11 Tf {x} {y} Td (Doc Chain's controlled copies will come out on this printer the same way.) Tj ET"
        );
        y -= 40.0;
        let rows = [
            ("Printer", self.printer),
            ("Connection", self.connection),
            ("Computer", self.computer),
            ("Printed", self.when),
            ("Agent version", self.agent_version),
            ("Color", if self.color { "color" } else { "grayscale" }),
        ];
        for (label, value) in rows {
            let _ = writeln!(
                c,
                "BT 0.4 g /F1 11 Tf {x} {y} Td ({}) Tj ET",
                pdf_text(label)
            );
            let _ = writeln!(
                c,
                "BT 0.09 g /F1 11 Tf {} {y} Td ({}) Tj ET",
                x + 110.0,
                pdf_text(&shorten(value, 70))
            );
            y -= 20.0;
        }

        // Gray steps, and color patches when printing in color.
        y -= 30.0;
        let _ = writeln!(c, "BT 0.4 g /F1 11 Tf {x} {y} Td (Gray steps) Tj ET");
        y -= 44.0;
        for step in 0u8..10 {
            let gray = f32::from(step) / 9.0;
            let _ = writeln!(
                c,
                "{gray:.3} g {} {y} 36 36 re f",
                x + f32::from(step) * 44.0
            );
        }
        let _ = writeln!(c, "0.6 G 0.5 w {x} {y} {} 36 re S", 9.0 * 44.0 + 36.0);
        if self.color {
            y -= 30.0;
            let _ = writeln!(c, "BT 0.4 g /F1 11 Tf {x} {y} Td (Color) Tj ET");
            y -= 44.0;
            let patches = [
                (0.0, 1.0, 1.0),
                (1.0, 0.0, 1.0),
                (1.0, 1.0, 0.0),
                (1.0, 0.0, 0.0),
                (0.0, 0.6, 0.0),
                (0.0, 0.2, 0.9),
            ];
            for (i, (r, g, b)) in patches.iter().enumerate() {
                let _ = writeln!(c, "{r} {g} {b} rg {} {y} 36 36 re f", x + i as f32 * 44.0);
            }
        }

        // Fine lines, to see the printer's sharpness.
        y -= 50.0;
        let _ = writeln!(c, "BT 0.4 g /F1 11 Tf {x} {y} Td (Fine lines) Tj ET");
        y -= 16.0;
        for i in 0..24 {
            let lx = x + i as f32 * 6.0;
            let _ = writeln!(c, "0 G 0.25 w {lx} {y} m {lx} {} l S", y - 40.0);
        }

        let _ = writeln!(
            c,
            "BT 0.4 g /F1 9 Tf {x} {} Td (The gray frame is half an inch in from the edges of a Letter page. If a side is missing, the printer trims it.) Tj ET",
            MARGIN + 14.0
        );
        c
    }

    /// The page as a PDF file.
    pub fn pdf(&self) -> Vec<u8> {
        let content = self.content();
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {WIDTH} {HEIGHT}] \
                 /Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R >>"
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_owned(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>"
                .to_owned(),
            format!(
                "<< /Length {} >>\nstream\n{content}endstream",
                content.len()
            ),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            let _ = write!(pdf, "{} 0 obj\n{object}\nendobj\n", i + 1);
        }
        let xref = pdf.len();
        let _ = write!(pdf, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
        for offset in offsets {
            let _ = writeln!(pdf, "{offset:010} 00000 n ");
        }
        let _ = write!(
            pdf,
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        );
        pdf.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(color: bool) -> TestPage<'static> {
        TestPage {
            printer: "Front office (HP)",
            connection: "ipp://10.0.0.169/ipp/print",
            computer: "FRONT-DESK",
            when: "December 8, 2026 3:04 PM",
            agent_version: "0.1.0",
            color,
        }
    }

    #[test]
    fn escapes_text_for_pdf() {
        assert_eq!(pdf_text(r"a (b) c\d"), r"a \(b\) c\\d");
        assert_eq!(pdf_text("café"), "caf?");
    }

    #[test]
    fn writes_a_pdf_whose_cross_reference_table_is_right() {
        let pdf = page(true).pdf();
        let text = String::from_utf8(pdf.clone()).unwrap();
        assert!(text.starts_with("%PDF-1.4\n"));
        assert!(text.contains(r"(Front office \(HP\)) Tj"));
        assert!(text.contains("rg"), "color patches when printing in color");
        let start: usize = text
            .rsplit("startxref\n")
            .next()
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(text[start..].starts_with("xref\n0 7\n"));
        // Every entry points at its object.
        for (n, line) in text[start..].lines().skip(3).take(6).enumerate() {
            let offset: usize = line[..10].parse().unwrap();
            assert!(
                text[offset..].starts_with(&format!("{} 0 obj", n + 1)),
                "object {}",
                n + 1
            );
        }
        let length: usize = text
            .split("/Length ")
            .nth(1)
            .unwrap()
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let stream = text.split_once(">>\nstream\n").unwrap().1;
        assert_eq!(&stream[length..length + 9], "endstream");
    }

    #[test]
    fn leaves_color_out_in_grayscale() {
        let text = String::from_utf8(page(false).pdf()).unwrap();
        assert!(!text.contains(" rg "));
    }
}
