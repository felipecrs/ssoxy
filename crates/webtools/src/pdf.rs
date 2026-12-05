//! A PDF's text, for `fetch`: what pdf-extract reads of it, page by page, off the async threads
//! and with a time limit, as the PDF is the site's and anything may be in it.
use anyhow::{Context, Result, anyhow};
use std::time::Duration;

/// The most a PDF may weigh for ssoxy to read it.
pub const MAX_BYTES: usize = 20 << 20;
/// How long reading one may take.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The text of the PDF in `bytes`, its pages a blank line apart, or why it has none.
pub async fn text(bytes: Vec<u8>) -> Result<String> {
    let read = tokio::task::spawn_blocking(move || pdf_extract::extract_text_from_mem(&bytes));
    let text = match tokio::time::timeout(TIMEOUT, read).await {
        Err(_) => return Err(anyhow!("reading it took over {} s", TIMEOUT.as_secs())),
        // A panic in the reader, on a file it doesn't expect.
        Ok(Err(_)) => return Err(anyhow!("ssoxy's PDF reader failed on it")),
        Ok(Ok(read)) => read.context("ssoxy's PDF reader can't parse it")?,
    };
    Ok(tidy(&text))
}

/// `text` without the spaces lines end with, and at most one blank line in a row: pages and
/// paragraphs stay apart, the empty space of a page's layout goes.
fn tidy(text: &str) -> String {
    let mut out = String::new();
    let mut blank = true;
    for line in text.lines().map(str::trim_end) {
        if line.trim().is_empty() {
            blank = true;
            continue;
        }
        if blank && !out.is_empty() {
            out.push('\n');
        }
        blank = false;
        out += line;
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_pdf_reads_as_its_text() {
        let pdf = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/bread.pdf"
        ));
        let text = text(pdf.unwrap()).await.unwrap();
        assert!(text.contains("Relatório de pães"), "{text}");
        assert!(text.contains("Farinha de trigo: 1000 g"), "{text}");
        // The second page, a blank line after the first.
        assert!(text.contains("ligaduras como fi, fl e ffi"), "{text}");
        assert!(!text.contains("\n\n\n"), "{text:?}");
        let e = super::text(b"%PDF-1.7 not really".to_vec())
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("can't parse it"), "{e:#}");
    }
}
