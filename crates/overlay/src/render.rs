//! Draws a [`Scene`] with egui and rasterizes it on the CPU into premultiplied RGBA pixels, at a time
//! and a scale. egui does the layout, the text and the hit-testing; `egui_software_backend` turns its
//! meshes into pixels, so no GPU, no OpenGL and no window system is needed, and the same arguments give
//! the same pixels, which the tests compare with golden images.
//!
//! Time is egui's input time: the scene's own [`Duration`], never a clock. Every motion here is
//! an easing of the time since its phase began ([`crate::anim`]).
use crate::{
    ButtonKind, Card, Phase, Scene,
    anim::{self, CHECK, ENTER, EXIT, RING},
    palette::{Palette, Rgb},
    scene::Action,
};
use egui::{
    Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect,
    Sense, Stroke, StrokeKind, Vec2,
    epaint::{PathShape, Shadow},
    text::LayoutJob,
};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use std::{sync::Arc, time::Duration};

/// Room around a card for its shadow.
pub const MARGIN: f32 = 10.0;
pub const CARD_W: f32 = 360.0;
/// The window is as wide as a card and its margins.
pub const WINDOW_W: f32 = CARD_W + 2.0 * MARGIN;
/// Between two cards.
const GAP: f32 = 6.0;
const PAD: f32 = 14.0;
const ICON: f32 = 28.0;
const TEXT_X: f32 = PAD + ICON + 12.0;
const CLOSE: f32 = 20.0;
const TEXT_W: f32 = CARD_W - TEXT_X - PAD - CLOSE;
const BUTTON_H: f32 = 26.0;
/// The most cards drawn at once; the rest are counted on a pill.
pub const MAX_CARDS: usize = 4;
/// The lowest a card after the first may end. With the pill under it the window is then at most
/// 672 px high, a 1080p screen at 150% without its taskbar: a taller one loses the top of its
/// oldest card, where the host it asks about is (ADR 0095).
// shortcut: a fixed height, the screen is not asked; pass the work area in if a lower screen matters.
const STACK_H: f32 = 630.0;
const PILL_H: f32 = 26.0;
/// How long **Allow** ignores a press after its card appears or moves: a click already on its way
/// must not land on a host nobody read (ADR 0095).
const ARM: Duration = Duration::from_secs(1);
/// The most rows of title and of detail.
const TITLE_ROWS: usize = 2;
const DETAIL_ROWS: usize = 3;
/// Taller than any window: egui lays out into it and the pixels are cut to what was used.
const SCREEN_H: f32 = 900.0;

/// Inter, subset to Latin (SIL OFL 1.1, `assets/Inter-LICENSE.txt`), regular and semibold. egui's own
/// default fonts are off: nothing here depends on a font of the system or of egui.
const REGULAR: &[u8] = include_bytes!("../assets/Inter-Regular-subset.ttf");
const SEMIBOLD: &[u8] = include_bytes!("../assets/Inter-SemiBold-subset.ttf");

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

/// One frame: the window's pixels (premultiplied RGBA, rows top to bottom), what the user did, and
/// whether the pointer is over something to click.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[u8; 4]>,
    pub actions: Vec<Action>,
    pub pointing: bool,
}

/// egui's context, the software rasterizer and the input waiting for the next frame.
pub struct Gui {
    ctx: egui::Context,
    soft: EguiSoftwareRender,
    events: Vec<egui::Event>,
    pointer: Option<Pos2>,
    /// When the frame that last took a press was drawn.
    pressed_at: Duration,
}

impl Default for Gui {
    fn default() -> Self {
        let ctx = egui::Context::default();
        let mut fonts = FontDefinitions::empty();
        fonts
            .font_data
            .insert("inter".into(), Arc::new(FontData::from_static(REGULAR)));
        fonts.font_data.insert(
            "inter-semibold".into(),
            Arc::new(FontData::from_static(SEMIBOLD)),
        );
        fonts
            .families
            .insert(FontFamily::Proportional, vec!["inter".into()]);
        fonts
            .families
            .insert(FontFamily::Monospace, vec!["inter".into()]);
        fonts
            .families
            .insert(semibold(), vec!["inter-semibold".into()]);
        ctx.set_fonts(fonts);
        Self {
            ctx,
            soft: EguiSoftwareRender::new(ColorFieldOrder::Rgba),
            events: Vec::new(),
            pointer: None,
            pressed_at: Duration::ZERO,
        }
    }
}

impl Gui {
    pub(crate) fn pointer_moved(&mut self, at: Option<(f32, f32)>) {
        self.pointer = at.map(|(x, y)| Pos2::new(x, y));
        self.events.push(match self.pointer {
            Some(p) => egui::Event::PointerMoved(p),
            None => egui::Event::PointerGone,
        });
    }

    pub(crate) fn pointer_button(&mut self, pressed: bool) {
        if let Some(pos) = self.pointer {
            self.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }
}

fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

fn color(c: Rgb) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

fn alpha(c: Rgb, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.0, c.1, c.2, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn text_job(text: &str, font: FontId, color: Color32, rows: usize) -> LayoutJob {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, TEXT_W);
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = false;
    job
}

/// What a button is, per card: its kind, where it is and whether it was clicked.
struct Laid {
    title: Arc<egui::Galley>,
    detail: Arc<egui::Galley>,
    buttons: Vec<(ButtonKind, Arc<egui::Galley>)>,
    height: f32,
}

impl Scene {
    /// Draws the scene at `now`: the pixels, and what the user did in it since the last frame (the
    /// pointer and button events queued with [`Scene::pointer_moved`] and [`Scene::pointer_button`]).
    /// A click needs two frames, the press and the release.
    pub fn frame(&mut self, now: Duration, opts: &Options) -> Frame {
        let pal = Palette::of(opts.dark);
        let Scene { entries, gui } = self;
        if entries.is_empty() {
            gui.events.clear();
            return Frame {
                width: 1,
                height: 1,
                pixels: vec![[0; 4]],
                actions: Vec::new(),
                pointing: false,
            };
        }
        let mut clicks: Vec<(usize, Option<ButtonKind>)> = Vec::new();
        let mut used = 0.0;
        let mut pointing = false;
        gui.ctx.set_pixels_per_point(opts.scale);
        let pressed =
            |e: &egui::Event| matches!(e, egui::Event::PointerButton { pressed: true, .. });
        let pressed_now = gui.events.iter().any(pressed);
        if pressed_now {
            gui.pressed_at = now;
        }
        let mut tops = Vec::new();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(WINDOW_W, SCREEN_H),
            )),
            time: Some(now.as_secs_f64()),
            events: std::mem::take(&mut gui.events),
            ..Default::default()
        };
        let out = gui.ctx.run_ui(raw, |ui| {
            let mut top = MARGIN;
            for (i, e) in entries.iter().take(MAX_CARDS).enumerate() {
                let laid = lay_out(ui, &e.card, Scene::waited(e, now), &pal);
                if i > 0 && top + laid.height > STACK_H {
                    break;
                }
                let entered = anim::ease_out_cubic(anim::progress(
                    now.saturating_sub(e.appeared),
                    Duration::ZERO,
                    ENTER,
                ));
                let left = e.leaving.map_or(0.0, |t| {
                    anim::progress(now.saturating_sub(t), Duration::ZERO, EXIT)
                });
                let since = now.saturating_sub(e.phase_since);
                let mut dx = 0.0;
                if !opts.reduce_motion {
                    dx = (1.0 - entered) * 24.0 + left * 24.0;
                    if matches!(e.card.phase, Phase::Failed { .. }) {
                        dx += anim::shake(since);
                    }
                }
                let rect = Rect::from_min_size(
                    Pos2::new(MARGIN + dx, top),
                    Vec2::new(CARD_W, laid.height),
                );
                let mut painter = ui.painter().clone();
                painter.set_opacity(entered * (1.0 - left));
                let live = e.leaving.is_none();
                let hit = draw_card(
                    ui, &painter, rect, &e.card, &laid, since, live, opts, &pal, i,
                );
                pointing |= hit.pointing;
                if let Some(c) = hit.click {
                    clicks.push((i, c));
                }
                tops.push(top);
                top += laid.height + GAP;
            }
            let hidden = entries.len().saturating_sub(tops.len());
            if hidden > 0 {
                let rect = Rect::from_min_size(Pos2::new(MARGIN, top), Vec2::new(CARD_W, PILL_H));
                let p = ui.painter();
                p.rect_filled(rect, PILL_H / 2.0, color(pal.surface));
                p.rect_stroke(
                    rect,
                    PILL_H / 2.0,
                    Stroke::new(1.0_f32, color(pal.border)),
                    StrokeKind::Inside,
                );
                p.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    format!("+{hidden} more waiting"),
                    FontId::new(12.0, FontFamily::Proportional),
                    color(pal.muted),
                );
                top += PILL_H + GAP;
            }
            used = top - GAP + MARGIN;
        });
        let (width, height) = (
            (WINDOW_W * opts.scale).ceil() as u32,
            (used * opts.scale).ceil() as u32,
        );
        let mut pixels = vec![[0u8; 4]; (width * height) as usize];
        let jobs = gui.ctx.tessellate(out.shapes, out.pixels_per_point);
        let mut buffer = BufferMutRef::new(&mut pixels, width as usize, height as usize);
        gui.soft.render(
            &mut buffer,
            &jobs,
            &out.textures_delta,
            out.pixels_per_point,
        );
        // A card behind the pill arms again when it shows.
        for e in entries.iter_mut().skip(tops.len()) {
            e.placed = None;
        }
        // The window holds to a corner of the screen, so a card has moved when its top or the
        // window's height has.
        for (e, top) in entries.iter_mut().zip(tops) {
            if e.placed.is_none_or(|(at, _)| at != (top, used)) {
                e.placed = Some(((top, used), now));
            }
        }
        if pressed_now || !clicks.is_empty() {
            eprintln!(
                "DBG frame now={now:?} pressed_at={:?} press={pressed_now} clicks={clicks:?} placed={:?} pointer={:?}",
                gui.pressed_at,
                entries.iter().map(|e| e.placed).collect::<Vec<_>>(),
                gui.pointer
            );
        }
        clicks.retain(|&(i, what)| {
            what != Some(ButtonKind::Allow)
                || entries[i]
                    .placed
                    .is_some_and(|(_, since)| gui.pressed_at >= since + ARM)
        });
        // A click or a close happened: tell the sender, and start the card leaving.
        let ids: Vec<(String, Option<ButtonKind>)> = clicks
            .into_iter()
            .map(|(i, what)| (entries[i].card.id.clone(), what))
            .collect();
        let mut actions = Vec::new();
        for (id, what) in ids {
            match what {
                Some(button) => actions.push(Action::Click { id, button }),
                None => actions.extend(self.dismiss(&id, now)),
            }
        }
        Frame {
            width,
            height,
            pixels,
            actions,
            pointing,
        }
    }
}

/// Lays a card's text out in egui, to know its height before anything is drawn.
fn lay_out(ui: &egui::Ui, card: &Card, waited: Duration, pal: &Palette) -> Laid {
    let p = ui.painter();
    // The host is what the user says yes to: never cut (ADR 0095).
    let title_rows = match card.phase {
        Phase::NotInAllow => usize::MAX,
        _ => TITLE_ROWS,
    };
    let title = p.layout_job(text_job(
        &card.title(),
        FontId::new(13.0, semibold()),
        color(pal.fg),
        title_rows,
    ));
    let detail = p.layout_job(text_job(
        &card.detail(waited),
        FontId::new(12.0, FontFamily::Proportional),
        color(pal.muted),
        DETAIL_ROWS,
    ));
    let buttons: Vec<_> = card
        .buttons
        .iter()
        .map(|k| {
            (
                *k,
                p.layout_no_wrap(
                    k.label().to_owned(),
                    FontId::new(12.0, semibold()),
                    Color32::WHITE,
                ),
            )
        })
        .collect();
    let mut h = PAD + title.size().y + 3.0 + detail.size().y;
    if !buttons.is_empty() {
        h += 10.0 + BUTTON_H;
    }
    Laid {
        title,
        detail,
        buttons,
        height: (h + PAD).max(2.0 * PAD + ICON),
    }
}

struct Hit {
    /// `Some(None)` is the ×, `Some(Some(k))` a button.
    click: Option<Option<ButtonKind>>,
    pointing: bool,
}

#[allow(clippy::too_many_arguments)]
fn draw_card(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    card: &Card,
    laid: &Laid,
    since: Duration,
    live: bool,
    opts: &Options,
    pal: &Palette,
    index: usize,
) -> Hit {
    let radius = CornerRadius::same(12);
    let shadow = Shadow {
        offset: [0, 2],
        blur: 8,
        spread: 0,
        color: Color32::from_black_alpha(if pal.dark { 110 } else { 40 }),
    };
    p.add(shadow.as_shape(rect, radius));
    p.rect_filled(rect, radius, color(pal.surface));
    p.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, color(pal.border)),
        StrokeKind::Inside,
    );
    icon(
        p,
        rect.min + Vec2::new(PAD + ICON / 2.0, PAD + ICON / 2.0),
        &card.phase,
        since,
        opts,
        pal,
    );
    let text_at = rect.min + Vec2::new(TEXT_X, PAD);
    p.galley(text_at, laid.title.clone(), color(pal.fg));
    let detail_at = text_at + Vec2::new(0.0, laid.title.size().y + 3.0);
    p.galley(detail_at, laid.detail.clone(), color(pal.muted));
    let mut hit = Hit {
        click: None,
        pointing: false,
    };
    // Buttons, left to right under the text.
    let mut x = rect.min.x + TEXT_X;
    let y = detail_at.y + laid.detail.size().y + 10.0;
    for (n, (kind, label)) in laid.buttons.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(label.size().x + 24.0, BUTTON_H));
        x += r.width() + 8.0;
        // Allow only takes a pointer: not focusable, so neither Enter nor Space can press it, and
        // never the filled button, which reads as the default (ADR 0095).
        let allows = *kind == ButtonKind::Allow;
        let sense = match (live, allows) {
            (false, _) => Sense::hover(),
            (true, true) => Sense::CLICK,
            (true, false) => Sense::click(),
        };
        let resp = ui.interact(
            r,
            egui::Id::new(("overlay-button", index, *kind as u8)),
            sense,
        );
        let hot = live && resp.hovered();
        hit.pointing |= hot;
        let filled = n == 0 && !allows;
        let (fill, ink) = if filled {
            (
                if hot {
                    shade(pal.accent, 0.82)
                } else {
                    color(pal.accent)
                },
                color(pal.on_accent),
            )
        } else {
            (
                if hot {
                    alpha(pal.border, 0.45)
                } else {
                    color(pal.surface)
                },
                color(pal.fg),
            )
        };
        p.rect_filled(r, 7.0, fill);
        if !filled {
            p.rect_stroke(
                r,
                7.0,
                Stroke::new(
                    1.0_f32,
                    if hot {
                        color(pal.muted)
                    } else {
                        color(pal.border)
                    },
                ),
                StrokeKind::Inside,
            );
        }
        p.galley_with_override_text_color(
            Pos2::new(r.min.x + 12.0, r.center().y - label.size().y / 2.0),
            label.clone(),
            ink,
        );
        if live && resp.clicked() {
            hit.click = Some(Some(*kind));
        }
    }
    // The close ×.
    let c = Rect::from_min_size(
        Pos2::new(rect.max.x - PAD - CLOSE + 4.0, rect.min.y + PAD - 4.0),
        Vec2::splat(CLOSE),
    );
    let resp = ui.interact(
        c,
        egui::Id::new(("overlay-close", index)),
        if live { Sense::click() } else { Sense::hover() },
    );
    let hot = live && resp.hovered();
    hit.pointing |= hot;
    if hot {
        p.circle_filled(c.center(), 9.0, alpha(pal.border, 0.6));
    }
    let col = if hot { color(pal.fg) } else { color(pal.muted) };
    line(
        p,
        &[
            c.center() + Vec2::new(-3.5, -3.5),
            c.center() + Vec2::new(3.5, 3.5),
        ],
        1.4,
        col,
    );
    line(
        p,
        &[
            c.center() + Vec2::new(3.5, -3.5),
            c.center() + Vec2::new(-3.5, 3.5),
        ],
        1.4,
        col,
    );
    if live && resp.clicked() {
        hit.click = Some(None);
    }
    hit
}

fn shade(c: Rgb, k: f32) -> Color32 {
    let f = |v: u8| (f32::from(v) * k).round() as u8;
    Color32::from_rgb(f(c.0), f(c.1), f(c.2))
}

/// A polyline with round ends, as the card's strokes have.
fn line(p: &egui::Painter, pts: &[Pos2], width: f32, col: Color32) {
    if pts.len() < 2 {
        return;
    }
    p.add(PathShape::line(pts.to_vec(), Stroke::new(width, col)));
    for end in [pts[0], pts[pts.len() - 1]] {
        p.circle_filled(end, width / 2.0, col);
    }
}

fn icon(p: &egui::Painter, c: Pos2, phase: &Phase, since: Duration, opts: &Options, pal: &Palette) {
    let calm = opts.reduce_motion;
    let tone = match phase {
        Phase::Opening
        | Phase::Renewing
        | Phase::WaitingSignIn
        | Phase::AllowInExtension
        | Phase::Notice { .. } => pal.accent,
        Phase::NoCookie { .. } | Phase::NeedsYou { .. } | Phase::NotInAllow | Phase::TimedOut => {
            pal.warn
        }
        Phase::Done { .. } => pal.ok,
        Phase::Failed { .. } => pal.bad,
    };
    let white = color(pal.on_accent);
    let v = |x: f32, y: f32| c + Vec2::new(x, y);
    match phase {
        Phase::Opening | Phase::Renewing => spinner(p, c, tone, since, calm),
        Phase::Notice { .. } => {
            p.circle_filled(c, 14.0, color(tone));
            p.circle_filled(v(0.0, -5.5), 1.6, white);
            line(p, &[v(0.0, -1.5), v(0.0, 6.0)], 2.4, white);
        }
        Phase::WaitingSignIn | Phase::NoCookie { .. } => {
            spinner(p, c, tone, since, calm);
            pulse(p, c, tone, since, calm);
        }
        Phase::NeedsYou { .. } | Phase::NotInAllow => {
            pulse(p, c, tone, since, calm);
            p.circle_filled(c, 14.0, color(tone));
            line(p, &[v(0.0, -6.0), v(0.0, 1.5)], 2.4, white);
            p.circle_filled(v(0.0, 5.8), 1.5, white);
        }
        Phase::AllowInExtension => {
            pulse(p, c, tone, since, calm);
            p.circle_filled(c, 14.0, color(tone));
            line(p, &[v(-5.5, 0.0), v(5.5, 0.0)], 2.4, white);
            line(p, &[v(0.0, -5.5), v(0.0, 5.5)], 2.4, white);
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
                let t = anim::progress(since, Duration::ZERO, RING);
                p.circle_stroke(
                    c,
                    14.0 + 14.0 * anim::ease_out_cubic(t),
                    Stroke::new(2.0_f32, alpha(tone, 0.4 * (1.0 - t))),
                );
            }
            p.circle_filled(c, (14.0 * pop).max(0.01), color(tone));
            let f = if calm {
                1.0
            } else {
                anim::ease_out_cubic(anim::progress(since, Duration::from_millis(140), CHECK))
            };
            line(
                p,
                &partial(&[v(-5.5, 0.5), v(-1.5, 4.5), v(6.0, -4.0)], f),
                2.6,
                white,
            );
        }
        Phase::Failed { .. } => {
            p.circle_filled(c, 14.0, color(tone));
            line(p, &[v(-4.5, -4.5), v(4.5, 4.5)], 2.4, white);
            line(p, &[v(4.5, -4.5), v(-4.5, 4.5)], 2.4, white);
        }
        Phase::TimedOut => {
            p.circle_filled(c, 14.0, color(tone));
            line(p, &[v(-3.2, -5.0), v(-3.2, 5.0)], 2.6, white);
            line(p, &[v(3.2, -5.0), v(3.2, 5.0)], 2.6, white);
        }
    }
}

fn spinner(p: &egui::Painter, c: Pos2, tone: Rgb, since: Duration, calm: bool) {
    p.circle_stroke(c, 10.5, Stroke::new(2.6_f32, alpha(tone, 0.22)));
    // Reduced motion draws the arc where a turn starts, and does not turn it.
    let (start, sweep) = if calm {
        (-std::f32::consts::FRAC_PI_2, 4.2)
    } else {
        anim::spinner(since)
    };
    let pts: Vec<Pos2> = (0..=28)
        .map(|i| c + Vec2::angled(start + sweep * i as f32 / 28.0) * 10.5)
        .collect();
    line(p, &pts, 2.6, color(tone));
}

/// A ring that spreads from the icon and fades, once every breath: "still waiting".
fn pulse(p: &egui::Painter, c: Pos2, tone: Rgb, since: Duration, calm: bool) {
    if !calm {
        let t = anim::ease_out_cubic(anim::pulse(since));
        p.circle_stroke(
            c,
            15.0 + 6.0 * t,
            Stroke::new(1.6_f32, alpha(tone, 0.35 * (1.0 - t))),
        );
    }
}

/// The first `f` (0 to 1) of a polyline's length.
fn partial(points: &[Pos2], f: f32) -> Vec<Pos2> {
    let total: f32 = points.windows(2).map(|w| w[0].distance(w[1])).sum();
    let mut left = total * f.clamp(0.0, 1.0);
    let mut out = vec![points[0]];
    for w in points.windows(2) {
        let l = w[0].distance(w[1]);
        if left <= 0.0 {
            break;
        }
        if left >= l {
            out.push(w[1]);
            left -= l;
        } else {
            out.push(w[0].lerp(w[1], left / l));
            break;
        }
    }
    out
}
