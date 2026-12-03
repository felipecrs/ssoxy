//! PROBE (temporary, never merged): policy checks back to back from several threads for
//! `STORM_SECS`, each timed into the probe's events, so a browser that hangs shows when it started.
use ssoxy_core::config::BrowserKind;
use std::time::{Duration, Instant};

#[test]
#[ignore = "probe only"]
fn storm() {
    let secs: u64 = std::env::var("STORM_SECS").map_or(240, |s| s.parse().unwrap());
    let threads: usize = std::env::var("STORM_THREADS").map_or(3, |s| s.parse().unwrap());
    let end = Instant::now() + Duration::from_secs(secs);
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            std::thread::spawn(move || {
                let (mut ok, mut bad) = (0, 0);
                while Instant::now() < end {
                    let t = Instant::now();
                    let r = ssoxy_cdp::check_policies(BrowserKind::Chrome);
                    let detail = match &r {
                        Ok(()) => "ok".to_owned(),
                        Err(e) => format!("err {e:#}"),
                    };
                    ssoxy_cdp::probe::event("storm", t.elapsed().as_secs_f64(), &detail);
                    if r.is_ok() { ok += 1 } else { bad += 1 }
                }
                (ok, bad)
            })
        })
        .collect();
    let (mut ok, mut bad) = (0, 0);
    for h in handles {
        let (o, b) = h.join().unwrap();
        ok += o;
        bad += b;
    }
    eprintln!("storm: {ok} ok, {bad} failed");
}
