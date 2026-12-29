# ADR 0097: ssoxy reads a PDF's text with pdf_oxide, in a child process

Status: accepted (2026-12-28).

## Context

`fetch` answered "is a PDF, which ssoxy web cannot read yet". Datasheets and manuals are often
published only as PDF. Since [ADR 0096](0096-no-tab-for-a-file.md) ssoxy never opens one in the
user's browser, so it has to fetch and read the file itself.

## Decision

- **ssoxy fetches the file with its quiet client** ([ADR 0058](0058-quiet-fetch.md)): with no
  session under the `extension` method, and with the session for allowed hosts under `cookies` and
  `capture`. A tab of the user's browser is never involved, so under `extension` a PDF behind a
  sign-in is not read.
- **The text comes from [`pdf_oxide`](https://github.com/yfedoseev/pdf_oxide)**, plain text, page by
  page under `## Page N`, and `start_index` pages through it as through any page.
- **It is parsed in a child process** (`ssoxy pdf-text`, hidden): the file is anyone's and the
  release build has `panic = "abort"`, so a panic in the parser would end ssoxy and every call it
  holds.
- **Caps:** 64 MiB of file, downloaded within the quiet client's 25 s; then 8 MiB of text, 20 s of
  reading and 1 GiB of memory (Windows and Linux; macOS does not enforce it). Text read before a cap
  or a crash is returned, and its first line says where it stops.
- A file that needs a password, a broken one and one whose pages are only pictures fail as
  `unsupported`. There is no OCR.

## Evidence

2026-12-28, Windows 11, 16 cores, 32 GB, rustc 1.101, each library in the same small program built
with ssoxy's release profile.

Twelve public files, 6.8 MB to 33 MB and up to 653 pages: data sheets (RP2040, ESP32 in English and
Chinese, LM317 in English and Japanese, ATmega328P, STM32F103), manuals (Bash, IRS publication 17,
NIST SP 800-63B), a two-column paper (arXiv 1512.03385) and the GDPR in Portuguese. Recall is the
share of the words PDFium extracts that the library also extracts. Then 1,244 broken and hostile
files: the [pdf.js test set](https://github.com/mozilla/pdf.js/tree/master/test/pdfs) and 108 made
from the twelve (cut, bytes flipped) or written to attack (a decompression bomb, deep nesting,
reference cycles, 100,000 pages), each with 20 s and 2 GB.

| Library | Program size | Twelve files, total / slowest | Recall, Chinese sheet | Broken files: read / error / crash / over a limit |
|---|---|---|---|---|
| pdf_oxide 0.3.81 | 7.5 MB | 21 s / 5.7 s on one core | 0.99 | 1211 / 33 / 0 / 0 |
| unpdf 0.67.0 | 4.0 MB | 6.9 s / 1.7 s on 16 cores, 34.6 s / 9.9 s on one | 0.98 | 1201 / 42 / 0 / 1 |
| pdf-inspector 1.27.2 | 5.2 MB | 40.6 s / 18.7 s | 0.31 | 1138 / 101 / 0 / 5 |
| pdf-extract 0.12.1 | 1.1 MB | 32.3 s / 13.3 s | 0.31 | 1047 / 113 / 83 / 1 |
| lopdf 0.48 | 1.4 MB | 20.7 s / 7.4 s | 0.29 | 1172 / 72 / 0 / 0 |

"Program size" is over an empty program's 123 KB. All five pass `deny.toml`.

- Three libraries get under a third of the words of the Chinese data sheet: rejected.
- `pdf-extract` crashed on 83 files, which is why the parser does not run in ssoxy's process.
- `unpdf` is the runner-up: half the size. It reads fewer of the broken files, one stayed over 20 s,
  its speed comes from using every core, and it has one maintainer and started in 2026. Its option
  to drop running headers loses 8% of the words of the Japanese sheet.
- `pdf_oxide` had the best text on every file compared and no crash or timeout.

In ssoxy's own release build for Windows x64 the change adds 5.9 MB to the binary (23.8 MB to
29.6 MB).

That build read five PDFs from their sites under `extension`, each in one `fetch` with nothing sent
to the extension, download included: a TI data sheet (27 pages) in 0.9 s, an arXiv paper (15) in
1.1 s, the Chinese ESP32 sheet (74) in 3.6 s, IRS publication 17 (142) in 4.1 s and a Microchip data
sheet (653 pages, 33 MB) in 6.0 s.

Not compared: PDFium, the reference here, is a C++ library that each release would have to build or
ship for six targets.
