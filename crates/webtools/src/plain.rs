//! A public page over plain HTTP, before a browser: one request that looks like Chrome's, down to
//! its TLS and HTTP/2 handshakes, without the user's cookies (docs/adr/0023-own-browser-looks-regular.md).
//! The page comes as the server sent it, without its scripts run: the caller judges whether that
//! is the page or a shell a browser has to fill in.
use crate::page::Page;
use anyhow::{Context, Result};
use futures_util::StreamExt;
use std::time::Duration;
use url::Url;
use wreq_util::{Emulation, Platform, Profile};

/// The most a page may weigh: a heavier one goes to a browser.
const MAX_BYTES: usize = 8 << 20;
/// How long the whole request may take.
const TIMEOUT: Duration = Duration::from_secs(10);

pub struct Plain {
    client: wreq::Client,
    /// The `Accept-Language` header, as Chrome sends it for its `--lang`.
    languages: Option<String>,
}

impl Plain {
    /// A client that looks like Chrome on this machine's OS, asking for pages in `lang` when
    /// given, as ssoxy's own browser does.
    pub fn new(lang: Option<&str>) -> Result<Plain> {
        let platform = match std::env::consts::OS {
            "windows" => Platform::Windows,
            "macos" => Platform::MacOS,
            _ => Platform::Linux,
        };
        let emulation = (Emulation::builder())
            .profile(Profile::Chrome149)
            .platform(platform)
            .build();
        let client = (wreq::Client::builder())
            .emulation(emulation)
            .timeout(TIMEOUT)
            // As Chrome, which follows 20.
            .redirect(wreq::redirect::Policy::limited(20))
            .build()
            .context("can't set up plain HTTP requests")?;
        Ok(Plain {
            client,
            languages: lang.map(languages),
        })
    }

    /// `url` as its server sends it, after redirects, or `None` when it is neither an HTML page
    /// nor a PDF. A PDF comes with its bytes in [`Page::pdf`], unless it weighs more than
    /// [`crate::pdf::MAX_BYTES`].
    pub async fn get(&self, url: &Url) -> Result<Option<Page>> {
        let mut request = self.client.get(url.as_str());
        if let Some(l) = &self.languages {
            request = request.header(wreq::header::ACCEPT_LANGUAGE, l);
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        let at = Url::parse(&response.uri().to_string())?;
        let header = (response.headers().get(wreq::header::CONTENT_TYPE))
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let mime = (header.split(';').next().unwrap_or_default())
            .trim()
            .to_ascii_lowercase();
        let max = match mime.as_str() {
            "text/html" | "application/xhtml+xml" => MAX_BYTES,
            "application/pdf" => crate::pdf::MAX_BYTES,
            _ => return Ok(None),
        };
        let mut body = Vec::new();
        let mut chunks = response.bytes_stream();
        let mut whole = true;
        while let Some(chunk) = chunks.next().await {
            body.extend_from_slice(&chunk?);
            if body.len() > max {
                whole = false;
                break;
            }
        }
        let page = Page {
            url: at,
            status,
            title: String::new(),
            content_type: mime,
            html: String::new(),
            linked: None,
            pdf: None,
            held: None,
            state: String::new(),
        };
        if page.content_type == "application/pdf" {
            return Ok(Some(Page {
                pdf: whole.then_some(body),
                ..page
            }));
        }
        if !whole {
            return Ok(None);
        }
        let html = decode(&body, &header);
        let title = (dom_query::Document::from(html.as_str()))
            .select("head title")
            .first()
            .text()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        Ok(Some(Page {
            title,
            html,
            ..page
        }))
    }
}

/// `Accept-Language` for `lang`, as Chrome sends it: `pt-BR` asks for `pt-BR,pt;q=0.9`.
fn languages(lang: &str) -> String {
    match lang.split_once('-') {
        Some((base, _)) => format!("{lang},{base};q=0.9"),
        None => lang.to_owned(),
    }
}

/// `body` as text, in the charset its `Content-Type` names, else its byte order mark, else the
/// one a `<meta>` near its top names, else UTF-8.
fn decode(body: &[u8], content_type: &str) -> String {
    let named = |text: &str| {
        let at = text.to_ascii_lowercase().find("charset=")? + "charset=".len();
        let label: String = (text[at..].trim_start_matches(['"', '\'']).chars())
            .take_while(|c| c.is_ascii_alphanumeric() || "-_:.".contains(*c))
            .collect();
        encoding_rs::Encoding::for_label(label.as_bytes())
    };
    let head = String::from_utf8_lossy(&body[..body.len().min(1024)]);
    let encoding = (named(content_type))
        .or_else(|| encoding_rs::Encoding::for_bom(body).map(|(e, _)| e))
        .or_else(|| named(&head))
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode(body).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_reads_in_the_charset_it_names() {
        let latin = b"<meta charset=\"iso-8859-1\"><p>p\xe3o</p>";
        assert!(decode(latin, "text/html").contains("pão"));
        // The header wins over the page.
        let utf8 = "<meta charset=\"iso-8859-1\"><p>pão</p>".as_bytes();
        assert!(decode(utf8, "text/html; charset=UTF-8").contains("pão"));
        let equiv =
            b"<meta http-equiv=Content-Type content='text/html; charset=windows-1252'>\x93q\x94";
        assert!(decode(equiv, "").contains("\u{201c}q\u{201d}"));
        assert!(decode("plain é".as_bytes(), "").contains("é"));
    }

    /// One local server's answers: `/r` redirects to `/p`, a page in Latin-1 that shows the
    /// request's headers; `/j` is JSON.
    fn serve(listener: std::net::TcpListener) {
        use std::io::{BufRead, BufReader, Write};
        for mut conn in listener.incoming().flatten() {
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let (mut first, mut seen) = (String::new(), String::new());
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                seen += &line;
            }
            let (head, body): (&str, Vec<u8>) = match first.split(' ').nth(1).unwrap() {
                "/r" => ("302 Found\r\nLocation: /p", vec![]),
                "/p" => {
                    let mut b = b"<title> P\xe3o </title><pre>".to_vec();
                    b.extend(seen.to_ascii_lowercase().bytes());
                    ("200 OK\r\nContent-Type: text/html; charset=iso-8859-1", b)
                }
                "/f" => (
                    "200 OK\r\nContent-Type: application/pdf",
                    b"%PDF-1.7".to_vec(),
                ),
                _ => ("200 OK\r\nContent-Type: application/json", b"{}".to_vec()),
            };
            let reply = format!(
                "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = conn.write_all(&[reply.as_bytes(), &body].concat());
        }
    }

    #[tokio::test]
    async fn a_page_comes_as_chrome_would_ask_for_it() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || serve(listener));
        let plain = Plain::new(Some("pt-BR")).unwrap();
        let at = |path: &str| Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
        let page = plain.get(&at("/r")).await.unwrap().unwrap();
        assert_eq!(
            (page.url, page.status, page.title.as_str()),
            (at("/p"), 200, "Pão")
        );
        assert!(page.html.contains("chrome/149"), "{}", page.html);
        assert!(
            page.html.contains("accept-language: pt-br,pt;q=0.9"),
            "{}",
            page.html
        );
        assert!(page.html.contains("accept-encoding: gzip"), "{}", page.html);
        assert!(!page.html.contains("cookie"), "{}", page.html);
        assert!(plain.get(&at("/j")).await.unwrap().is_none());
        // A PDF comes as its bytes.
        let pdf = plain.get(&at("/f")).await.unwrap().unwrap();
        assert_eq!(pdf.content_type, "application/pdf");
        assert_eq!(pdf.pdf.as_deref(), Some(&b"%PDF-1.7"[..]));
    }

    #[test]
    fn languages_follow_chromes() {
        assert_eq!(languages("pt-BR"), "pt-BR,pt;q=0.9");
        assert_eq!(languages("de"), "de");
    }
}
