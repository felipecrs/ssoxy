//! Easing and the timing of each motion. Every function takes the time since the motion began and
//! returns where it is, so a test asks for any frame and no clock or sleep is involved.
use std::time::Duration;

/// A card slides in and fades in.
pub const ENTER: Duration = Duration::from_millis(220);
/// A card fades out when it is dismissed or done.
pub const EXIT: Duration = Duration::from_millis(180);
/// The check mark of a finished wait is drawn along its path.
pub const CHECK: Duration = Duration::from_millis(420);
/// The soft ring that leaves a finished wait's icon.
pub const RING: Duration = Duration::from_millis(700);
/// The shake of a failure.
pub const SHAKE: Duration = Duration::from_millis(420);
/// A turn of the spinner.
pub const SPIN: Duration = Duration::from_millis(1100);
/// A breath of the pulse that says ssoxy is still waiting.
pub const PULSE: Duration = Duration::from_millis(1600);
/// How long a finished card stays before it leaves.
pub const DONE_STAYS: Duration = Duration::from_millis(2000);
/// How long a notice stays: long enough to read a sentence.
pub const NOTICE_STAYS: Duration = Duration::from_secs(8);

/// 0 to 1 as `since` goes from `delay` to `delay + length`, clamped.
pub fn progress(since: Duration, delay: Duration, length: Duration) -> f32 {
    if since <= delay {
        return 0.0;
    }
    ((since - delay).as_secs_f32() / length.as_secs_f32()).clamp(0.0, 1.0)
}

pub fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Overshoots a little before it settles: the pop of the check's disc.
pub fn ease_out_back(t: f32) -> f32 {
    let (c1, c3) = (1.70158_f32, 2.70158_f32);
    let t = t.clamp(0.0, 1.0) - 1.0;
    1.0 + c3 * t * t * t + c1 * t * t
}

/// The turn of the spinner in radians, with its arc breathing: it grows and shrinks as it goes, as
/// the platforms' own spinners do.
pub fn spinner(since: Duration) -> (f32, f32) {
    let turn = (since.as_secs_f32() / SPIN.as_secs_f32()).fract();
    let start = turn * std::f32::consts::TAU;
    let breathe = ease_in_out_cubic(
        ((since.as_secs_f32() / (SPIN.as_secs_f32() * 1.5)).fract() * 2.0 - 1.0).abs(),
    );
    (start, 1.0 + 3.2 * breathe)
}

/// 0 to 1 and back every [`PULSE`]: the ring around a waiting icon.
pub fn pulse(since: Duration) -> f32 {
    (since.as_secs_f32() / PULSE.as_secs_f32()).fract()
}

/// The sideways offset, in logical pixels, of a card that shakes: a sine that dies away.
pub fn shake(since: Duration) -> f32 {
    let t = progress(since, Duration::ZERO, SHAKE);
    if t >= 1.0 {
        return 0.0;
    }
    (t * std::f32::consts::TAU * 3.0).sin() * 6.0 * (1.0 - t)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn progress_is_clamped() {
        assert_eq!(progress(MS(0), MS(100), MS(200)), 0.0);
        assert_eq!(progress(MS(200), MS(100), MS(200)), 0.5);
        assert_eq!(progress(MS(900), MS(100), MS(200)), 1.0);
    }

    #[test]
    fn easings_run_from_zero_to_one() {
        for f in [ease_out_cubic, ease_in_out_cubic, ease_out_back] {
            assert!(f(0.0).abs() < 1e-5);
            assert!((f(1.0) - 1.0).abs() < 1e-5);
        }
        assert!(ease_out_back(0.7) > 1.0, "the pop overshoots");
        assert!(ease_out_cubic(0.5) > 0.5, "ease-out starts fast");
    }

    #[test]
    fn a_shake_dies_away() {
        assert_eq!(shake(MS(0)), 0.0);
        assert_eq!(shake(SHAKE), 0.0);
        let early = (0..20).map(|i| shake(MS(i * 5)).abs()).fold(0.0, f32::max);
        let late = (0..20)
            .map(|i| shake(MS(320 + i * 5)).abs())
            .fold(0.0, f32::max);
        assert!(early > late);
    }
}
