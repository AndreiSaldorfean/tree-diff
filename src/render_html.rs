//! Self-contained interactive HTML report.

use crate::model::Report;
use anyhow::Result;
use std::io::{BufWriter, Write};
use std::path::Path;

const TEMPLATE: &str = include_str!("report.html");
const MARK: &str = "__TREE_DIFF_DATA__";

/// Escapes `<` so the embedded JSON can never close the <script> tag.
struct ScriptSafe<W: Write>(W);

impl<W: Write> Write for ScriptSafe<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut start = 0;
        for (i, &b) in buf.iter().enumerate() {
            if b == b'<' {
                self.0.write_all(&buf[start..i])?;
                self.0.write_all(b"\\u003c")?;
                start = i + 1;
            }
        }
        self.0.write_all(&buf[start..])?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

pub fn write(report: &Report, path: &Path) -> Result<()> {
    let (head, tail) = TEMPLATE.split_once(MARK).expect("template marker");
    let mut out = BufWriter::new(std::fs::File::create(path)?);
    out.write_all(head.as_bytes())?;
    serde_json::to_writer(ScriptSafe(&mut out), report)?;
    out.write_all(tail.as_bytes())?;
    out.flush()?;
    Ok(())
}
