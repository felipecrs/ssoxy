//! A PDF's text, read by the real child process (`ssoxy pdf-text`).

use anyhow::Result;
use ssoxy_webtools::browser::{Browse, Load, Peek, Via};
use ssoxy_webtools::failure::{Code, Failure};
use ssoxy_webtools::markdown::Extract;
use ssoxy_webtools::page::{Page, Pdf};
use ssoxy_webtools::pdf;
use ssoxy_webtools::sites::Sites;
use ssoxy_webtools::tools::Web;
use std::path::Path;
use std::sync::Arc;
use url::Url;

/// A two-page PDF that says `Hello` on each page, its cross-reference table computed.
fn hello() -> Vec<u8> {
    let text = |s: &str| {
        let body = format!("BT /F1 12 Tf 72 720 Td ({s}) Tj ET");
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len())
    };
    let page = |content: u8| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>"
        )
    };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        page(5),
        text("Hello from page one"),
        page(7),
        text("Hello from page two"),
    ];
    let mut pdf = "%PDF-1.7\n".to_owned();
    let mut offsets = String::new();
    for (i, object) in objects.iter().enumerate() {
        offsets += &format!("{:010} 00000 n \n", pdf.len());
        pdf += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
    }
    let at = pdf.len();
    let size = objects.len() + 1;
    pdf += &format!(
        "xref\n0 {size}\n0000000000 65535 f \n{offsets}trailer\n<< /Size {size} /Root 1 0 R >>\n\
         startxref\n{at}\n%%EOF\n"
    );
    pdf.into_bytes()
}

async fn read(bytes: Vec<u8>) -> Result<String, Failure> {
    let exe = Path::new(env!("CARGO_BIN_EXE_ssoxy"));
    pdf::text(exe, bytes.into(), pdf::WITHIN, "https://example.org/a.pdf")
        .await
        .map_err(|e| Failure::of(&e))
}

#[tokio::test]
async fn reads_each_page() {
    let got = read(hello()).await.unwrap();
    assert!(got.starts_with("2 pages\n"), "{got}");
    let (one, two) = got.split_once("## Page 2").unwrap();
    assert!(one.contains("Hello from page one"), "{got}");
    assert!(two.contains("Hello from page two"), "{got}");
}

#[tokio::test]
async fn a_broken_file_is_a_failure_not_a_crash() {
    for bytes in [b"%PDF-1.7\n".to_vec(), b"<!doctype html>".to_vec()] {
        let f = read(bytes).await.unwrap_err();
        assert_eq!(f.code, Code::Unsupported, "{f}");
        assert!(f.message.contains("could not read it"), "{f}");
    }
}

#[tokio::test]
async fn a_file_over_the_cap_is_not_read() {
    let f = read(vec![0; pdf::MAX_PDF + 1]).await.unwrap_err();
    assert!(f.message.contains("over 64 MiB"), "{f}");
}

#[tokio::test]
async fn the_time_cap_stops_it() {
    let exe = Path::new(env!("CARGO_BIN_EXE_ssoxy"));
    let got = pdf::text(exe, hello().into(), std::time::Duration::ZERO, "a.pdf").await;
    let f = Failure::of(&got.unwrap_err());
    assert!(f.message.contains("took over 0 s"), "{f}");
}

/// A browser whose every page is the PDF, as the quiet client keeps one.
struct OnePdf(Arc<Vec<u8>>);

impl Browse for OnePdf {
    fn via(&self) -> Via {
        Via::User
    }
    async fn open(&self, url: &Url, _: Load) -> Result<Page> {
        Ok(Page {
            status: 200,
            content_type: "application/pdf".to_owned(),
            pdf: Some(Pdf(self.0.clone())),
            ..Page::from_html(url.as_str(), "")
        })
    }
    async fn unreachable(&self) -> Option<String> {
        None
    }
    async fn browser(&self) -> Option<String> {
        None
    }
    async fn seed(&self, _: &str, _: Vec<ssoxy_core::cookie::Cookie>) -> Result<()> {
        Ok(())
    }
    async fn forget(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn front(&self, _: u64) -> Result<()> {
        anyhow::bail!("no tab")
    }
    async fn peek(&self, _: u64, _: Peek) -> Result<Page> {
        anyhow::bail!("no tab")
    }
    fn release(&self, _: u64) {}
}

/// `fetch` gives the text of a PDF, paged as a page's Markdown is.
#[tokio::test]
async fn fetch_pages_through_a_pdfs_text() {
    let dir = tempfile::tempdir().unwrap();
    let web = Web::new(
        Arc::new(OnePdf(Arc::new(hello()))),
        Sites::load(dir.path()).unwrap(),
        &["example.org".to_owned()],
    )
    .with_pdf_reader(env!("CARGO_BIN_EXE_ssoxy").into());
    let url = "https://example.org/manual.pdf";
    let first = web.fetch(url, Extract::Auto, 0, 30).await.unwrap();
    assert!(first.content.starts_with("2 pages\n"), "{}", first.content);
    let next = first.next_start_index.expect("more to read");
    let rest = web.fetch(url, Extract::Auto, next, 1000).await.unwrap();
    let all = first.content + &rest.content;
    assert!(all.contains("## Page 2"), "{all}");
    assert!(all.contains("Hello from page two"), "{all}");
}
