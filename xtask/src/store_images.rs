//! `cargo xtask store-images`: renders the extension's icons from `docs/web-store/icon.svg`, and
//! the Chrome Web Store and Edge Add-ons images from the pages next to it, with headless Chrome on
//! a throwaway profile. Headless Chrome opens no window. `CHROME` names another Chrome or Chromium.

use crate::Result;
use std::mem::DropGuard;
use std::path::{Path, PathBuf};
use std::{env, fs};
use xshell::{Shell, cmd};

/// Stands in for the `chrome.*` calls popup.js makes, with the state in the page's query string:
/// the tab's URL, and the sites (comma-separated) already allowed. The popup reports a connection.
const POPUP_STUB: &str = r#"<script>
const state = new URLSearchParams(location.search);
const allowed = new Set((state.get("allowed") ?? "").split(",").filter(Boolean).map((s) => `*://${s}/*`));
window.chrome = {
  runtime: { sendMessage: (_message, reply) => reply({ status: "ready" }) },
  tabs: { query: (_query, reply) => reply([{ url: state.get("url") }]) },
  permissions: {
    contains: async ({ origins: [origin] }) => allowed.has(origin),
    request: async () => true,
    remove: async () => true,
  },
};
</script>
"#;

pub fn store_images() -> Result<i32> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let web = root.join("docs/web-store");
    let extension = root.join("crates/extension/extension");
    let tmp = env::temp_dir().join(format!("ssoxy-store-images-{}", std::process::id()));
    fs::create_dir_all(&tmp)?;
    let tmp = DropGuard::new(tmp, |t| {
        let _ = fs::remove_dir_all(t);
    });

    // The real popup, with the stub before its script.
    let popup = fs::read_to_string(extension.join("popup.html"))?;
    let script = format!(
        r#"<script src="{}"></script>"#,
        url(&extension.join("popup.js"))
    );
    let popup = popup.replace(
        r#"<script src="popup.js"></script>"#,
        &(POPUP_STUB.to_owned() + &script),
    );
    let popup_page = tmp.join("popup.html");
    fs::write(&popup_page, popup)?;

    let sh = Shell::new()?;
    let chrome = chrome()?;
    let profile = tmp.join("profile");
    let render = |page: &str, size: (u32, u32), out: &Path| -> Result {
        let window = format!("--window-size={},{}", size.0, size.1);
        let shot = format!("--screenshot={}", out.display());
        let profile = format!("--user-data-dir={}", profile.display());
        cmd!(sh, "{chrome} --headless {profile} --no-first-run --hide-scrollbars --default-background-color=00000000 --virtual-time-budget=3000 {window} {shot} {page}")
            .ignore_stderr()
            .quiet()
            .run()?;
        println!("wrote {}", out.display());
        Ok(())
    };

    // The icon fills the toolbar sizes. At 128 px it is the store icon: 96 px of art with 16 px of
    // transparent padding (https://developer.chrome.com/docs/webstore/images#icon-size).
    let svg = url(&web.join("icon.svg"));
    for (size, art) in [(16, 16), (32, 32), (48, 48), (128, 96), (300, 300)] {
        let page = tmp.join(format!("icon-{size}.html"));
        let margin = (size - art) / 2;
        fs::write(
            &page,
            format!(
                r#"<!doctype html><style>html,body{{margin:0;background:transparent}}img{{display:block;width:{art}px;height:{art}px;margin:{margin}px}}</style><img src="{svg}">"#
            ),
        )?;
        // 300 px is Edge Add-ons' recommended logo size; it goes with the other store images.
        let out = if size == 300 {
            web.join("logo-300.png")
        } else {
            extension.join(format!("icon-{size}.png"))
        };
        render(&url(&page), (size, size), &out)?;
    }
    let query = format!("?popup={}", url(&popup_page));
    render(
        &(url(&web.join("promo.html")) + &query),
        (440, 280),
        &web.join("promo-440x280.png"),
    )?;
    for n in [1, 2] {
        let page = url(&web.join(format!("screenshot-{n}.html"))) + &query;
        render(&page, (1280, 800), &web.join(format!("screenshot-{n}.png")))?;
    }
    Ok(0)
}

/// A `file://` URL for an absolute path, on any OS.
fn url(path: &Path) -> String {
    let path = path.display().to_string().replace('\\', "/");
    format!("file:///{}", path.trim_start_matches('/'))
}

fn chrome() -> Result<PathBuf> {
    if let Some(chrome) = env::var_os("CHROME") {
        return Ok(chrome.into());
    }
    let candidates: Vec<PathBuf> = if cfg!(windows) {
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(env::var_os)
            .map(|dir| PathBuf::from(dir).join(r"Google\Chrome\Application\chrome.exe"))
            .collect()
    } else if cfg!(target_os = "macos") {
        vec!["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into()]
    } else {
        [
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
        ]
        .map(PathBuf::from)
        .into()
    };
    candidates
        .into_iter()
        .find(|c| c.exists())
        .ok_or_else(|| "Chrome not found; set CHROME to a Chrome or Chromium executable".into())
}
