//! Draws a [`Scene`] into a pixmap of premultiplied RGBA pixels, at a time and a scale. Nothing here
//! reads a clock or opens a window: the same arguments give the same pixels, which the tests
//! compare with golden images.
use crate::{
    ButtonKind, Card, Phase, Scene,
    anim::{self, CHECK, ENTER, EXIT, RING},
    layout::{self, CARD_W, DETAIL_PX, LINE, MARGIN, Rect, TEXT_X, TITLE_PX, Tone},
    palette::{Palette, Rgb},
    scene::Placed,
    text::{Fonts, Weight},
};
use std::time::Duration;
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform,
};

/// How to draw: the display's scale, its color scheme, and whether the user asked for less motion.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Options {
    pub scale: f32,
    pub dark: bool,
    pub reduce_motion: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            scale: 1.0,
            dark: false,
            reduce_motion: false,
        }
    }
}

/// The scene at `now`. An empty scene is one transparent pixel.
pub fn render(scene: &Scene, now: Duration, opts: &Options) -> Pixmap {
    let s = opts.scale;
    let frame = scene.frame(now);
    let mut out = Pixmap::new(
        (frame.w * s).ceil().max(1.0) as u32,
        (frame.h * s).ceil().max(1.0) as u32,
    )
    .expect("a window has a size");
    let palette = Palette::of(opts.dark);
    for p in &frame.placed {
        draw_placed(&mut out, scene, p, now, opts, &palette);
    }
    if let Some(pill) = frame.pill {
        draw_pill(&mut out, &scene.fonts, scene.hidden(), pill, opts, &palette);
    }
    out
}

fn draw_placed(
    out: &mut Pixmap,
    scene: &Scene,
    p: &Placed,
    now: Duration,
    opts: &Options,
    pal: &Palette,
) {
    let e = p.entry;
    let s = opts.scale;
    let entered = anim::ease_out_cubic(anim::progress(
        now.saturating_sub(e.appeared),
        Duration::ZERO,
        ENTER,
    ));
    let left = e.leaving.map_or(0.0, |t| {
        anim::progress(now.saturating_sub(t), Duration::ZERO, EXIT)
    });
    let opacity = entered * (1.0 - left);
    let since = now.saturating_sub(e.phase_since);
    let mut dx = 0.0;
    if !opts.reduce_motion {
        dx = (1.0 - entered) * 24.0 + left * 24.0;
        if matches!(e.card.phase, Phase::Failed { .. }) {
            dx += anim::shake(since);
        }
    }
    let local_w = ((CARD_W + 2.0 * MARGIN) * s).ceil() as u32;
    let local_h = ((p.layout.height + 2.0 * MARGIN) * s).ceil() as u32;
    // What does not move (shadow, words, buttons) is drawn once and kept until a word, a button's
    // hover or the scale changes: a spinner then costs the icon and a copy, not the whole card.
    let over = |r: &Rect| {
        scene
            .pointer
            .is_some_and(|(px, py)| r.contains(px - MARGIN, py - p.top))
    };
    let key = Body {
        title: p.layout.title.clone(),
        detail: p.layout.detail.clone(),
        buttons: p
            .layout
            .buttons
            .iter()
            .map(|(k, r)| (*k, over(r)))
            .collect(),
        close: over(&p.layout.close),
        height: p.layout.height.to_bits(),
        scale: s.to_bits(),
        dark: opts.dark,
    };
    let kept = e
        .body
        .borrow()
        .as_ref()
        .filter(|(k, _)| *k == key)
        .map(|(_, pm)| pm.clone());
    let mut card = kept.unwrap_or_else(|| {
        let mut fresh = Pixmap::new(local_w, local_h).expect("a card has a size");
        Draw {
            pm: &mut fresh,
            fonts: &scene.fonts,
            s,
            pal,
        }
        .body(&p.layout, &key);
        *e.body.borrow_mut() = Some((key, fresh.clone()));
        fresh
    });
    Draw {
        pm: &mut card,
        fonts: &scene.fonts,
        s,
        pal,
    }
    .icon(&e.card, &p.layout, since, opts);
    out.draw_pixmap(
        ((dx) * s).round() as i32,
        ((p.top - MARGIN) * s).round() as i32,
        card.as_ref(),
        &PixmapPaint {
            opacity,
            ..PixmapPaint::default()
        },
        Transform::identity(),
        None,
    );
}

fn draw_pill(
    out: &mut Pixmap,
    fonts: &Fonts,
    hidden: usize,
    r: Rect,
    opts: &Options,
    pal: &Palette,
) {
    let s = opts.scale;
    let mut d = Draw {
        pm: out,
        fonts,
        s,
        pal,
    };
    let rect = Rect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
    };
    d.fill_rrect_abs(rect, r.h / 2.0, pal.surface.color());
    d.stroke_rrect_abs(rect, r.h / 2.0, pal.border.color(), 1.0);
    let text = format!("+{hidden} more waiting");
    let w = fonts.width(Weight::Regular, &text, DETAIL_PX);
    d.text_abs(
        Weight::Regular,
        &text,
        DETAIL_PX,
        r.x + (r.w - w) / 2.0,
        r.y + r.h / 2.0 + 4.0,
        pal.muted,
    );
}

/// What a card's body is drawn from: when it is the same, so are its pixels.
#[derive(PartialEq)]
pub(crate) struct Body {
    title: Vec<String>,
    detail: Vec<String>,
    buttons: Vec<(ButtonKind, bool)>,
    close: bool,
    height: u32,
    scale: u32,
    dark: bool,
}

struct Draw<'a> {
    pm: &'a mut Pixmap,
    fonts: &'a Fonts,
    s: f32,
    pal: &'a Palette,
}

impl Draw<'_> {
    /// Card-relative logical pixels to device pixels (the card's own pixmap has its margin).
    fn ts(&self) -> Transform {
        Transform::from_scale(self.s, self.s).pre_translate(MARGIN, MARGIN)
    }

    fn paint(color: tiny_skia::Color) -> Paint<'static> {
        let mut p = Paint::default();
        p.set_color(color);
        p.anti_alias = true;
        p
    }

    fn fill(&mut self, path: &Path, color: tiny_skia::Color) {
        let ts = self.ts();
        self.pm
            .fill_path(path, &Self::paint(color), FillRule::Winding, ts, None);
    }

    fn stroke(&mut self, path: &Path, color: tiny_skia::Color, width: f32) {
        let ts = self.ts();
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        self.pm
            .stroke_path(path, &Self::paint(color), &stroke, ts, None);
    }

    fn fill_rrect_abs(&mut self, r: Rect, radius: f32, color: tiny_skia::Color) {
        let path = rrect(r.x, r.y, r.w, r.h, radius);
        self.pm.fill_path(
            &path,
            &Self::paint(color),
            FillRule::Winding,
            Transform::from_scale(self.s, self.s),
            None,
        );
    }

    fn stroke_rrect_abs(&mut self, r: Rect, radius: f32, color: tiny_skia::Color, width: f32) {
        let path = rrect(
            r.x + width / 2.0,
            r.y + width / 2.0,
            r.w - width,
            r.h - width,
            radius - width / 2.0,
        );
        let stroke = Stroke {
            width,
            ..Stroke::default()
        };
        self.pm.stroke_path(
            &path,
            &Self::paint(color),
            &stroke,
            Transform::from_scale(self.s, self.s),
            None,
        );
    }

    fn disc(&mut self, cx: f32, cy: f32, r: f32, color: tiny_skia::Color) {
        if let Some(p) = PathBuilder::from_circle(cx, cy, r.max(0.01)) {
            self.fill(&p, color);
        }
    }

    fn ring(&mut self, cx: f32, cy: f32, r: f32, width: f32, color: tiny_skia::Color) {
        if let Some(p) = PathBuilder::from_circle(cx, cy, r.max(0.01)) {
            self.stroke(&p, color, width);
        }
    }

    fn line(&mut self, points: &[(f32, f32)], width: f32, color: tiny_skia::Color) {
        let mut pb = PathBuilder::new();
        for (i, (x, y)) in points.iter().enumerate() {
            if i == 0 {
                pb.move_to(*x, *y)
            } else {
                pb.line_to(*x, *y)
            }
        }
        if let Some(p) = pb.finish() {
            self.stroke(&p, color, width);
        }
    }

    /// `text` with its baseline at `y` and its left at `x`, in card pixels.
    fn text(&mut self, weight: Weight, text: &str, px: f32, x: f32, y: f32, color: Rgb) {
        self.text_abs(weight, text, px, x + MARGIN, y + MARGIN, color);
    }

    /// The same in the pixmap's own logical pixels.
    fn text_abs(&mut self, weight: Weight, text: &str, px: f32, x: f32, y: f32, color: Rgb) {
        let mut pen = x * self.s;
        let base = y * self.s;
        for c in text.chars() {
            let g = self.fonts.glyph(weight, c, px * self.s);
            let gx = (pen + g.xmin as f32).round() as i32;
            let gy = (base - g.height as f32 - g.ymin as f32).round() as i32;
            blit(self.pm, &g, gx, gy, color);
            pen += g.advance;
        }
    }

    /// Everything on a card but its icon.
    fn body(&mut self, l: &layout::CardLayout, key: &Body) {
        let pal = *self.pal;
        let body = Rect {
            x: 0.0,
            y: 0.0,
            w: CARD_W,
            h: l.height,
        };
        // The shadow: a few translucent rectangles, each a little larger, in place of a blur.
        let shadow = if pal.dark { 0.30 } else { 0.10 };
        for i in (1..=5).rev() {
            let grow = i as f32 * 1.4;
            let r = Rect {
                x: -grow,
                y: -grow + 2.0,
                w: CARD_W + 2.0 * grow,
                h: l.height + 2.0 * grow,
            };
            let path = rrect(r.x, r.y, r.w, r.h, 12.0 + grow);
            self.fill(
                &path,
                tiny_skia::Color::from_rgba(0.0, 0.0, 0.0, shadow / (i as f32 + 1.0) / 1.6)
                    .unwrap_or(tiny_skia::Color::TRANSPARENT),
            );
        }
        let path = rrect(0.0, 0.0, body.w, body.h, 12.0);
        self.fill(&path, pal.surface.color());
        let inner = rrect(0.5, 0.5, body.w - 1.0, body.h - 1.0, 11.5);
        self.stroke(&inner, pal.border.color(), 1.0);
        for (i, line) in l.title.iter().enumerate() {
            self.text(
                Weight::Semibold,
                line,
                TITLE_PX,
                TEXT_X,
                layout::PAD + 13.0 + layout::TITLE_LINE * i as f32,
                pal.fg,
            );
        }
        let below = layout::PAD + layout::TITLE_LINE * l.title.len() as f32 + 2.0;
        for (i, line) in l.detail.iter().enumerate() {
            let y = below + LINE * i as f32 + 11.5;
            self.text(Weight::Regular, line, DETAIL_PX, TEXT_X, y, pal.muted);
        }
        for (i, (kind, r)) in l.buttons.iter().enumerate() {
            let hot = key.buttons[i].1;
            let primary = i == 0;
            let path = rrect(r.x, r.y, r.w, r.h, 7.0);
            let label_x = r.x + 12.0;
            let label_y = r.y + r.h / 2.0 + 4.0;
            if primary {
                let fill = if hot {
                    shade(pal.accent, 0.82)
                } else {
                    pal.accent
                };
                self.fill(&path, fill.color());
                self.text(
                    Weight::Semibold,
                    kind.label(),
                    layout::BUTTON_PX,
                    label_x,
                    label_y,
                    pal.on_accent,
                );
            } else {
                self.fill(
                    &path,
                    if hot {
                        pal.border.with_alpha(0.45)
                    } else {
                        pal.surface.color()
                    },
                );
                let edge = rrect(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0, 6.5);
                self.stroke(
                    &edge,
                    if hot {
                        pal.muted.color()
                    } else {
                        pal.border.color()
                    },
                    1.0,
                );
                self.text(
                    Weight::Semibold,
                    kind.label(),
                    layout::BUTTON_PX,
                    label_x,
                    label_y,
                    pal.fg,
                );
            }
        }
        // The close ×.
        let c = l.close;
        let (cx, cy) = (c.x + c.w / 2.0, c.y + c.h / 2.0);
        if key.close {
            self.disc(cx, cy, 9.0, pal.border.with_alpha(0.6));
        }
        let col = if key.close { pal.fg } else { pal.muted };
        self.line(
            &[(cx - 3.5, cy - 3.5), (cx + 3.5, cy + 3.5)],
            1.4,
            col.color(),
        );
        self.line(
            &[(cx + 3.5, cy - 3.5), (cx - 3.5, cy + 3.5)],
            1.4,
            col.color(),
        );
    }

    fn tone(&self, phase: &Phase) -> Rgb {
        match layout::tone(phase) {
            Tone::Accent => self.pal.accent,
            Tone::Warn => self.pal.warn,
            Tone::Ok => self.pal.ok,
            Tone::Bad => self.pal.bad,
        }
    }

    fn icon(&mut self, card: &Card, l: &layout::CardLayout, since: Duration, opts: &Options) {
        let (cx, cy) = l.icon;
        let color = self.tone(&card.phase);
        let calm = opts.reduce_motion;
        let white = self.pal.on_accent;
        match &card.phase {
            Phase::Opening => self.spinner(cx, cy, color, since, calm),
            Phase::WaitingSignIn | Phase::NoCookie { .. } => {
                self.spinner(cx, cy, color, since, calm);
                self.pulse(cx, cy, color, since, calm);
            }
            Phase::NeedsYou { .. } => {
                self.pulse(cx, cy, color, since, calm);
                self.disc(cx, cy, 14.0, color.color());
                self.line(&[(cx, cy - 6.0), (cx, cy + 1.5)], 2.4, white.color());
                self.disc(cx, cy + 5.8, 1.5, white.color());
            }
            Phase::AllowInExtension => {
                self.pulse(cx, cy, color, since, calm);
                self.disc(cx, cy, 14.0, color.color());
                self.line(&[(cx - 5.5, cy), (cx + 5.5, cy)], 2.4, white.color());
                self.line(&[(cx, cy - 5.5), (cx, cy + 5.5)], 2.4, white.color());
            }
            Phase::Done { .. } => {
                let pop = if calm {
                    1.0
                } else {
                    anim::ease_out_back(anim::progress(
                        since,
                        Duration::ZERO,
                        Duration::from_millis(200),
                    ))
                };
                if !calm {
                    let p = anim::progress(since, Duration::ZERO, RING);
                    self.ring(
                        cx,
                        cy,
                        14.0 + 14.0 * anim::ease_out_cubic(p),
                        2.0,
                        color.with_alpha(0.4 * (1.0 - p)),
                    );
                }
                self.disc(cx, cy, 14.0 * pop, color.color());
                let f = if calm {
                    1.0
                } else {
                    anim::ease_out_cubic(anim::progress(since, Duration::from_millis(140), CHECK))
                };
                let tick = partial(
                    &[
                        (cx - 5.5, cy + 0.5),
                        (cx - 1.5, cy + 4.5),
                        (cx + 6.0, cy - 4.0),
                    ],
                    f,
                );
                if tick.len() > 1 {
                    self.line(&tick, 2.6, white.color());
                }
            }
            Phase::Failed { .. } => {
                self.disc(cx, cy, 14.0, color.color());
                self.line(
                    &[(cx - 4.5, cy - 4.5), (cx + 4.5, cy + 4.5)],
                    2.4,
                    white.color(),
                );
                self.line(
                    &[(cx + 4.5, cy - 4.5), (cx - 4.5, cy + 4.5)],
                    2.4,
                    white.color(),
                );
            }
            Phase::TimedOut => {
                self.disc(cx, cy, 14.0, color.color());
                self.line(
                    &[(cx - 3.2, cy - 5.0), (cx - 3.2, cy + 5.0)],
                    2.6,
                    white.color(),
                );
                self.line(
                    &[(cx + 3.2, cy - 5.0), (cx + 3.2, cy + 5.0)],
                    2.6,
                    white.color(),
                );
            }
        }
    }

    fn spinner(&mut self, cx: f32, cy: f32, color: Rgb, since: Duration, calm: bool) {
        self.ring(cx, cy, 10.5, 2.6, color.with_alpha(0.22));
        // Reduced motion draws the arc where a turn starts, and does not turn it.
        let (start, sweep) = if calm {
            (-std::f32::consts::FRAC_PI_2, 4.2)
        } else {
            anim::spinner(since)
        };
        let n = 28;
        let pts: Vec<(f32, f32)> = (0..=n)
            .map(|i| {
                let a = start + sweep * i as f32 / n as f32;
                (cx + 10.5 * a.cos(), cy + 10.5 * a.sin())
            })
            .collect();
        self.line(&pts, 2.6, color.color());
    }

    /// A ring that spreads from the icon and fades, once every breath: "still waiting".
    fn pulse(&mut self, cx: f32, cy: f32, color: Rgb, since: Duration, calm: bool) {
        if calm {
            return;
        }
        let p = anim::ease_out_cubic(anim::pulse(since));
        self.ring(
            cx,
            cy,
            15.0 + 6.0 * p,
            1.6,
            color.with_alpha(0.35 * (1.0 - p)),
        );
    }
}

/// The first `f` (0 to 1) of a polyline's length.
fn partial(points: &[(f32, f32)], f: f32) -> Vec<(f32, f32)> {
    let len = |a: (f32, f32), b: (f32, f32)| ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
    let total: f32 = points.windows(2).map(|w| len(w[0], w[1])).sum();
    let mut left = total * f.clamp(0.0, 1.0);
    let mut out = vec![points[0]];
    for w in points.windows(2) {
        let l = len(w[0], w[1]);
        if left <= 0.0 {
            break;
        }
        if left >= l {
            out.push(w[1]);
            left -= l;
        } else {
            let t = left / l;
            out.push((
                w[0].0 + (w[1].0 - w[0].0) * t,
                w[0].1 + (w[1].1 - w[0].1) * t,
            ));
            break;
        }
    }
    out
}

/// `c` darkened by `k` (1 is unchanged).
fn shade(c: Rgb, k: f32) -> Rgb {
    let f = |v: u8| (f32::from(v) * k).round() as u8;
    Rgb(f(c.0), f(c.1), f(c.2))
}

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = 0.552_284_8 * r;
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(x + w - r, y);
    p.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    p.line_to(x + w, y + h - r);
    p.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    p.line_to(x + r, y + h);
    p.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    p.close();
    p.finish().expect("a rounded rectangle is a path")
}

/// A glyph's coverage over the pixmap, in `color`, with its top left at `x`, `y`.
fn blit(pm: &mut Pixmap, g: &crate::text::Glyph, x: i32, y: i32, color: Rgb) {
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    for row in 0..g.height {
        for col in 0..g.width {
            let (px, py) = (x + col as i32, y + row as i32);
            if px < 0 || py < 0 || px >= w || py >= h {
                continue;
            }
            let a = f32::from(g.coverage[row * g.width + col]) / 255.0;
            if a <= 0.0 {
                continue;
            }
            let i = (py * w + px) as usize * 4;
            for (k, v) in [color.0, color.1, color.2].into_iter().enumerate() {
                data[i + k] = (f32::from(v) * a + f32::from(data[i + k]) * (1.0 - a)).round() as u8;
            }
            data[i + 3] = (a * 255.0 + f32::from(data[i + 3]) * (1.0 - a)).round() as u8;
        }
    }
}
