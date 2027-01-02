//! The text of a PDF. The library parses in a child process (`ssoxy pdf-text`): the file is
//! anyone's, and the release build aborts on a panic, so a parser fed a hostile file must not run
//! in ssoxy itself. See docs/adr/0098-pdf-text.md.

use crate::failure::{Code, Failure};
use anyhow::{Context, Result};
use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The hidden command that is the child.
pub const COMMAND: &str = "pdf-text";

/// The largest PDF ssoxy reads. The largest datasheet measured was 33 MB.
pub const MAX_PDF: usize = 64 << 20;
/// The most text kept from one PDF, which `start_index` pages through.
const MAX_TEXT: usize = 8 << 20;
/// How long reading may take. The slowest real file measured took 7 s.
pub const WITHIN: Duration = Duration::from_secs(20);
/// The most memory the child may take. Real files measured used under 250 MB.
const MAX_MEMORY: usize = 1 << 30;

/// The child's exit code for a file it cannot read, with the reason on stderr.
const UNREADABLE: i32 = 3;

/// The child: the PDF on stdin, its text on stdout, page by page, so that what it read before it
/// ran out of time or memory is kept.
pub fn child() -> u8 {
    // The parent kills it at `WITHIN`; this is for a parent that was itself killed.
    std::thread::spawn(|| {
        std::thread::sleep(WITHIN * 2);
        std::process::exit(1);
    });
    ssoxy_core::run::cap_memory(MAX_MEMORY);
    match print() {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("{why}");
            UNREADABLE as u8
        }
    }
}

fn print() -> Result<(), String> {
    let mut pdf = Vec::new();
    (std::io::stdin().take(MAX_PDF as u64 + 1))
        .read_to_end(&mut pdf)
        .map_err(|e| e.to_string())?;
    if pdf.len() > MAX_PDF {
        return Err(too_big());
    }
    let doc = pdf_oxide::PdfDocument::from_bytes(pdf).map_err(|e| e.to_string())?;
    if !doc.is_authenticated() {
        return Err("it needs a password".into());
    }
    let pages = doc.page_count().map_err(|e| e.to_string())?;
    let mut out = std::io::stdout().lock();
    let mut say = |text: std::fmt::Arguments| {
        out.write_fmt(text)
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())
    };
    say(format_args!("{pages} pages\n"))?;
    for i in 0..pages {
        let n = i + 1;
        match doc.extract_text(i) {
            Ok(text) if text.trim().is_empty() => {}
            Ok(text) => say(format_args!("\n## Page {n}\n\n{}\n", text.trim_end()))?,
            Err(_) => say(format_args!(
                "\n## Page {n}\n\n(ssoxy could not read this page)\n"
            ))?,
        }
    }
    Ok(())
}

fn too_big() -> String {
    format!("it is over {} MiB", MAX_PDF >> 20)
}

/// The text of `pdf`, read by `exe pdf-text`: the page count, then each page that has text under
/// `## Page N`. What was read before `within` ran out, the text's cap or a crash is returned, and
/// the first line says where it stops. `name` is the address, for the failures.
pub async fn text(exe: &Path, pdf: Arc<Vec<u8>>, within: Duration, name: &str) -> Result<String> {
    let fail = |why: &str| -> anyhow::Error {
        Failure::new(Code::Unsupported, format!("{name} is a PDF, and {why}"))
            .agent("Use another source for what it says.")
            .into()
    };
    if pdf.len() > MAX_PDF {
        return Err(fail(&too_big()));
    }
    let mut cmd = tokio::process::Command::new(exe);
    cmd.arg(COMMAND)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // `CREATE_NO_WINDOW`: no console window when the MCP host has none.
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().context("starting ssoxy to read a PDF")?;
    let (Some(mut stdin), Some(mut out), Some(mut err)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        anyhow::bail!("ssoxy's PDF reader has no pipes");
    };
    // Beside the reading, so that neither side waits on a full pipe. A child that stops early
    // breaks it, and its exit says why.
    let writing = tokio::spawn(async move {
        let _ = stdin.write_all(&pdf).await;
    });
    let deadline = tokio::time::Instant::now() + within;
    let mut read = Vec::new();
    let mut stopped = loop {
        if read.len() >= MAX_TEXT {
            break Some(format!("the text is over {} MiB", MAX_TEXT >> 20));
        }
        match tokio::time::timeout_at(deadline, out.read_buf(&mut read)).await {
            Ok(Ok(0)) => break None,
            Ok(more) => {
                more.context("reading the PDF's text")?;
            }
            Err(_) => break Some(format!("reading took over {} s", within.as_secs())),
        }
    };
    if stopped.is_some() {
        let _ = child.kill().await;
    }
    writing.abort();
    let mut said = String::new();
    // Bounded: the reader prints one line.
    let _ = (&mut err).take(4096).read_to_string(&mut said).await;
    let status = child.wait().await.context("waiting for the PDF's text")?;
    if stopped.is_none() && !status.success() {
        if status.code() == Some(UNREADABLE) {
            return Err(fail(&format!("ssoxy could not read it: {}", said.trim())));
        }
        stopped = Some("the reader crashed or ran out of memory".into());
    }
    read.truncate(MAX_TEXT);
    let read = String::from_utf8_lossy(&read);
    let last = (read.lines().rev()).find_map(|l| l.strip_prefix("## Page "));
    match (last, stopped) {
        (Some(_), None) => Ok(read.into_owned()),
        (Some(page), Some(why)) => {
            let (count, rest) = read.split_once('\n').unwrap_or((&read, ""));
            Ok(format!(
                "{count}. The text stops at page {page}: {why}.\n{rest}"
            ))
        }
        (None, Some(why)) => Err(fail(&format!("{why} before any text of it"))),
        (None, None) => Err(Failure::new(
            Code::Unsupported,
            format!(
                "{name} is a PDF, and it has no text: its pages are pictures, such as a scan, \
                 which ssoxy cannot read"
            ),
        )
        .agent(
            "Save it with `download` and open the file with a tool that shows a page as a \
             picture, if you have one, or use another source.",
        )
        .into()),
    }
}
