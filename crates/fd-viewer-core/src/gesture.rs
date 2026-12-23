//! Touch gestures to remote input. Pure logic: no clock, no I/O, no threads. The caller feeds
//! touch events (view points, milliseconds) and calls [`Gestures::tick`] regularly (for long
//! press); it gets back [`Action`]s to forward to the session.
//!
//! Direct-touch model (the finger is the pointer):
//!
//! | gesture                      | result                                                  |
//! |------------------------------|---------------------------------------------------------|
//! | tap                          | move + left click at the touch point                    |
//! | two quick taps               | second click snapped to the first point (double click)  |
//! | long press (500 ms, no move) | right click                                             |
//! | two-finger tap               | right click at the midpoint                             |
//! | one-finger drag              | left-button drag; in pan mode it moves the view instead |
//! | pinch                        | local zoom (view transform only, nothing is sent)       |
//! | two-finger drag, zoomed in   | moves the view; in pan mode it scrolls the host         |
//! | two-finger drag, whole screen| scroll wheel (content follows the fingers)              |
//! | three-finger drag            | moves the view                                          |
//!
//! Tuned for hitting small desktop buttons from a phone. A drag presses the button where the
//! finger first landed, and only after `drag_delay_ms`, so the first finger of a pinch does not
//! press anything on the host. `right_once` turns the next tap into a right click.

use fd_proto::{InputEvent, MouseButton, NORM_MAX};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GestureConfig {
    /// Movement below this (view points) still counts as a tap.
    pub slop: f32,
    /// Longest two-finger tap. (A one-finger touch is a tap until it becomes a long press.)
    pub tap_max_ms: u64,
    pub long_press_ms: u64,
    /// A one-finger drag presses the button only after this long (a second finger may follow).
    pub drag_delay_ms: u64,
    /// Finger-distance change that makes a two-finger gesture a pinch (points).
    pub pinch_slop: f32,
    /// View points of two-finger pan per wheel notch.
    pub notch_points: f32,
    pub double_tap_ms: u64,
    pub double_tap_dist: f32,
    pub max_zoom: f32,
}

impl Default for GestureConfig {
    fn default() -> Self {
        Self {
            slop: 10.0,
            tap_max_ms: 300,
            long_press_ms: 500,
            drag_delay_ms: 120,
            pinch_slop: 12.0,
            notch_points: 40.0,
            double_tap_ms: 400,
            double_tap_dist: 24.0,
            max_zoom: 8.0,
        }
    }
}

// ------------------------------------------------------------------ view transform

/// Maps view points to host screen pixels. `scale` = view points per screen pixel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewXf {
    /// Where the picture is drawn: x, y, w, h in view points.
    pub viewport: (f32, f32, f32, f32),
    /// Host screen size in pixels.
    pub screen: (f32, f32),
    pub scale: f32,
    /// Screen pixel shown at the viewport's top-left corner (negative = letterbox margin).
    pub origin: (f32, f32),
    max_zoom: f32,
}

impl ViewXf {
    pub fn new(viewport: (f32, f32, f32, f32), screen: (u32, u32)) -> Self {
        let mut v = Self {
            viewport,
            screen: (screen.0.max(1) as f32, screen.1.max(1) as f32),
            scale: 1.0,
            origin: (0.0, 0.0),
            max_zoom: GestureConfig::default().max_zoom,
        };
        v.fit();
        v
    }

    fn fit_scale(&self) -> f32 {
        (self.viewport.2 / self.screen.0).min(self.viewport.3 / self.screen.1).max(1e-6)
    }

    /// Show the whole screen, centred.
    pub fn fit(&mut self) {
        self.scale = self.fit_scale();
        self.origin = (0.0, 0.0);
        self.clamp();
    }

    pub fn zoom_factor(&self) -> f32 {
        self.scale / self.fit_scale()
    }

    /// Resize the drawing area. A view that showed the whole screen still does afterwards, unless
    /// `keep_scale` (the on-screen keyboard: same view, partly covered).
    pub fn set_viewport(&mut self, viewport: (f32, f32, f32, f32), keep_scale: bool) {
        let fitted = !self.zoomed();
        self.viewport = viewport;
        let fit = self.fit_scale();
        self.scale = if keep_scale {
            self.scale.max(fit)
        } else if fitted {
            fit
        } else {
            self.scale.clamp(fit, fit * self.max_zoom)
        };
        self.clamp();
    }

    /// The host screen changed size: start over with the whole screen.
    pub fn set_screen(&mut self, screen: (u32, u32)) {
        self.screen = (screen.0.max(1) as f32, screen.1.max(1) as f32);
        self.fit();
    }

    pub fn zoomed(&self) -> bool {
        self.zoom_factor() > 1.01
    }

    /// Pan so that a normalised host position is as central as the screen edges allow.
    pub fn center_on(&mut self, n: (u16, u16)) {
        let px = |v: u16, full: f32| v as f32 / NORM_MAX as f32 * (full - 1.0);
        self.origin = (
            px(n.0, self.screen.0) - self.viewport.2 / self.scale / 2.0,
            px(n.1, self.screen.1) - self.viewport.3 / self.scale / 2.0,
        );
        self.clamp();
    }

    pub fn to_screen(&self, p: (f32, f32)) -> (f32, f32) {
        (self.origin.0 + (p.0 - self.viewport.0) / self.scale, self.origin.1 + (p.1 - self.viewport.1) / self.scale)
    }

    /// Multiply the zoom by `factor` keeping the screen point under `anchor` fixed.
    pub fn zoom_at(&mut self, factor: f32, anchor: (f32, f32)) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let fit = self.fit_scale();
        let under = self.to_screen(anchor);
        // Never below the current scale: the keyboard may have shrunk the viewport.
        let max = (fit * self.max_zoom).max(self.scale);
        self.scale = (self.scale * factor).clamp(fit, max);
        self.origin = (
            under.0 - (anchor.0 - self.viewport.0) / self.scale,
            under.1 - (anchor.1 - self.viewport.1) / self.scale,
        );
        self.clamp();
    }

    /// Move the picture with the fingers by (dx, dy) view points.
    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.origin.0 -= dx / self.scale;
        self.origin.1 -= dy / self.scale;
        self.clamp();
    }

    fn clamp(&mut self) {
        let vis = (self.viewport.2 / self.scale, self.viewport.3 / self.scale);
        let axis = |o: f32, vis: f32, full: f32| if vis >= full { (full - vis) / 2.0 } else { o.clamp(0.0, full - vis) };
        self.origin = (axis(self.origin.0, vis.0, self.screen.0), axis(self.origin.1, vis.1, self.screen.1));
    }

    /// The part of the screen currently visible, normalised 0..=NORM_MAX: (x, y, w, h).
    /// Suitable for `SetView` (after the caller debounces, see viewer.rs `update_view_request`).
    pub fn visible_norm(&self) -> (u16, u16, u16, u16) {
        let vis = (self.viewport.2 / self.scale, self.viewport.3 / self.scale);
        let n = |v: f32, full: f32| ((v / full).clamp(0.0, 1.0) * NORM_MAX as f32).round() as u16;
        let x0 = self.origin.0.max(0.0);
        let y0 = self.origin.1.max(0.0);
        let x1 = (self.origin.0 + vis.0).min(self.screen.0);
        let y1 = (self.origin.1 + vis.1).min(self.screen.1);
        (n(x0, self.screen.0), n(y0, self.screen.1), n(x1 - x0, self.screen.0), n(y1 - y0, self.screen.1))
    }

    /// Normalised host position under a view point; `None` outside the picture or viewport.
    /// Same arithmetic as viewer.rs `norm`.
    pub fn norm(&self, p: (f32, f32)) -> Option<(u16, u16)> {
        let (vx, vy, vw, vh) = self.viewport;
        if p.0 < vx || p.1 < vy || p.0 >= vx + vw || p.1 >= vy + vh {
            return None;
        }
        let s = self.to_screen(p);
        if s.0 < 0.0 || s.1 < 0.0 || s.0 >= self.screen.0 || s.1 >= self.screen.1 {
            return None;
        }
        Some(self.norm_clamped(p))
    }

    /// Like [`norm`](Self::norm) but clamps to the screen edge (for drags that leave the picture).
    pub fn norm_clamped(&self, p: (f32, f32)) -> (u16, u16) {
        let s = self.to_screen(p);
        let n = |v: f32, full: f32| ((v / (full - 1.0).max(1.0)).clamp(0.0, 1.0) * NORM_MAX as f32).round() as u16;
        (n(s.0, self.screen.0), n(s.1, self.screen.1))
    }
}

// ------------------------------------------------------------------ recogniser

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Began,
    Moved,
    Ended,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchEvent {
    pub id: u64,
    pub phase: Phase,
    /// View points.
    pub x: f32,
    pub y: f32,
    pub t_ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Forward to the host.
    Input(InputEvent),
    /// The local zoom/pan changed: redraw, and (debounced) send `SetView` from `view().visible_norm()`.
    ViewChanged,
}

#[derive(Debug, Clone, Copy)]
struct Finger {
    id: u64,
    start: (f32, f32),
    cur: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Undecided,
    /// Left button held on the host.
    Drag,
    Scroll,
    Pinch,
    /// One finger (pan mode) or three.
    ViewPan,
    /// Ignore the rest of this gesture (a finger was added or removed mid-way).
    Dead,
}

/// (time, view point, normalised host point) of the previous tap.
type LastTap = (u64, (f32, f32), (u16, u16));

pub struct Gestures {
    cfg: GestureConfig,
    view: ViewXf,
    /// One finger pans the view and two fingers always scroll, instead of drag / pan-or-scroll.
    pub pan_mode: bool,
    /// The next tap is a right click (resets itself).
    pub right_once: bool,
    fingers: Vec<Finger>,
    max_fingers: usize,
    moved: bool,
    mode: Mode,
    start_t: u64,
    button_down: bool,
    last_c: (f32, f32),
    last_d: f32,
    scroll_acc: (f32, f32),
    scroll_primed: bool,
    last_tap: Option<LastTap>,
}

fn centroid(f: &[Finger]) -> (f32, f32) {
    let n = f.len().max(1) as f32;
    (f.iter().map(|x| x.cur.0).sum::<f32>() / n, f.iter().map(|x| x.cur.1).sum::<f32>() / n)
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

impl Gestures {
    pub fn new(viewport: (f32, f32, f32, f32), screen: (u32, u32)) -> Self {
        Self::with_config(GestureConfig::default(), viewport, screen)
    }

    pub fn with_config(cfg: GestureConfig, viewport: (f32, f32, f32, f32), screen: (u32, u32)) -> Self {
        let mut view = ViewXf::new(viewport, screen);
        view.max_zoom = cfg.max_zoom;
        Self {
            cfg,
            view,
            pan_mode: false,
            right_once: false,
            fingers: Vec::new(),
            max_fingers: 0,
            moved: false,
            mode: Mode::Dead,
            start_t: 0,
            button_down: false,
            last_c: (0.0, 0.0),
            last_d: 0.0,
            scroll_acc: (0.0, 0.0),
            scroll_primed: false,
            last_tap: None,
        }
    }

    pub fn view(&self) -> &ViewXf {
        &self.view
    }
    pub fn view_mut(&mut self) -> &mut ViewXf {
        &mut self.view
    }

    fn mv(&self, p: (f32, f32)) -> Action {
        let (x, y) = self.view.norm_clamped(p);
        Action::Input(InputEvent::MouseMove { x, y })
    }

    fn button(&mut self, down: bool, out: &mut Vec<Action>) {
        self.button_down = down;
        out.push(Action::Input(InputEvent::MouseButton { button: MouseButton::Left, down }));
    }

    fn right_click(&mut self, n: (u16, u16), out: &mut Vec<Action>) {
        self.right_once = false;
        self.last_tap = None;
        out.push(Action::Input(InputEvent::MouseMove { x: n.0, y: n.1 }));
        out.push(Action::Input(InputEvent::MouseButton { button: MouseButton::Right, down: true }));
        out.push(Action::Input(InputEvent::MouseButton { button: MouseButton::Right, down: false }));
    }

    /// The only finger has moved: decide what the drag does. Stays undecided during `drag_delay_ms`.
    fn start_one_finger_drag(&mut self, t: u64, out: &mut Vec<Action>) {
        let f = self.fingers[0];
        if self.pan_mode {
            self.mode = Mode::ViewPan;
            self.last_c = f.cur;
        } else if self.view.norm(f.start).is_none() {
            self.mode = Mode::Dead;
        } else if t.saturating_sub(self.start_t) >= self.cfg.drag_delay_ms {
            self.mode = Mode::Drag;
            out.push(self.mv(f.start));
            self.button(true, out);
            out.push(self.mv(f.cur));
        }
    }

    fn reset(&mut self) {
        self.fingers.clear();
        self.max_fingers = 0;
        self.moved = false;
        self.mode = Mode::Dead;
        self.scroll_acc = (0.0, 0.0);
        self.scroll_primed = false;
    }

    /// Feed one touch event.
    pub fn touch(&mut self, ev: TouchEvent) -> Vec<Action> {
        self.touch_batch(&[ev])
    }

    /// Feed all touch events of one UI frame (UIKit delivers every moved finger together). Multi-
    /// finger gestures are evaluated once per batch, so the midpoint does not wobble while the
    /// fingers' positions are applied one by one.
    pub fn touch_batch(&mut self, evs: &[TouchEvent]) -> Vec<Action> {
        let mut out = Vec::new();
        let mut moved = false;
        for ev in evs {
            if ev.phase == Phase::Moved {
                moved |= self.apply_move(*ev);
            } else {
                if moved {
                    self.on_move(ev.t_ms, &mut out);
                    moved = false;
                }
                self.apply(*ev, &mut out);
            }
        }
        if moved {
            self.on_move(evs.last().map_or(0, |e| e.t_ms), &mut out);
        }
        out
    }

    fn apply_move(&mut self, ev: TouchEvent) -> bool {
        let Some(i) = self.fingers.iter().position(|f| f.id == ev.id) else { return false };
        let p = (ev.x, ev.y);
        self.fingers[i].cur = p;
        if dist(self.fingers[i].start, p) > self.cfg.slop {
            self.moved = true;
        }
        true
    }

    fn apply(&mut self, ev: TouchEvent, out: &mut Vec<Action>) {
        let p = (ev.x, ev.y);
        match ev.phase {
            Phase::Began => {
                if self.fingers.iter().any(|f| f.id == ev.id) {
                    return;
                }
                if self.fingers.is_empty() {
                    self.reset();
                    self.mode = Mode::Undecided;
                    self.start_t = ev.t_ms;
                } else if self.button_down {
                    // A second finger turns a held-button drag into something else: let go.
                    self.button(false, out);
                }
                self.fingers.push(Finger { id: ev.id, start: p, cur: p });
                self.max_fingers = self.max_fingers.max(self.fingers.len());
                let n = self.fingers.len();
                if n >= 2 {
                    if n == 2 && matches!(self.mode, Mode::Drag | Mode::ViewPan) {
                        self.mode = Mode::Undecided;
                    }
                    self.last_c = centroid(&self.fingers);
                    self.last_d = if n == 2 { dist(self.fingers[0].cur, self.fingers[1].cur) } else { 0.0 };
                    if n >= 3 {
                        self.mode = Mode::ViewPan;
                    }
                }
            }
            Phase::Moved => {}
            Phase::Ended | Phase::Cancelled => {
                let Some(i) = self.fingers.iter().position(|f| f.id == ev.id) else { return };
                self.fingers[i].cur = p;
                let cancel = ev.phase == Phase::Cancelled;
                if self.fingers.len() == 1 {
                    self.on_last_lift(ev.t_ms, cancel, out);
                    self.reset();
                } else {
                    // Remember where a possible two-finger tap happened before the finger goes.
                    if self.max_fingers == 2 && self.fingers.len() == 2 {
                        self.last_c = centroid(&self.fingers);
                    }
                    if cancel {
                        if self.button_down {
                            self.button(false, out);
                        }
                        self.fingers.clear();
                        self.max_fingers = 0;
                        self.mode = Mode::Dead;
                    } else {
                        self.fingers.remove(i);
                        if matches!(self.mode, Mode::Drag | Mode::ViewPan) {
                            self.mode = Mode::Dead;
                        }
                        if self.fingers.len() >= 2 {
                            self.last_c = centroid(&self.fingers);
                        }
                    }
                }
            }
        }
    }

    fn on_move(&mut self, t: u64, out: &mut Vec<Action>) {
        let n = self.fingers.len();
        match (n, self.mode) {
            (1, Mode::Undecided) if self.max_fingers == 1 && self.moved => {
                self.start_one_finger_drag(t, out);
            }
            (1, Mode::Drag) => out.push(self.mv(self.fingers[0].cur)),
            (2, Mode::Undecided | Mode::Scroll | Mode::Pinch) => {
                let c = centroid(&self.fingers);
                let d = dist(self.fingers[0].cur, self.fingers[1].cur);
                if self.mode == Mode::Undecided {
                    let dc = dist(c, self.last_c);
                    let dd = (d - self.last_d).abs();
                    if dd >= self.cfg.pinch_slop && dd > dc {
                        self.mode = Mode::Pinch;
                    } else if dc >= self.cfg.slop {
                        // Zoomed in, two fingers move the view (pinch and pan together).
                        let pan = self.view.zoomed() && !self.pan_mode;
                        self.mode = if pan { Mode::Pinch } else { Mode::Scroll };
                    } else {
                        return;
                    }
                    // Start from here so the slop distance does not jump the content.
                    self.last_c = c;
                    self.last_d = d;
                    return;
                }
                let (dx, dy) = (c.0 - self.last_c.0, c.1 - self.last_c.1);
                if self.mode == Mode::Pinch {
                    if self.last_d > 1.0 && d > 1.0 {
                        self.view.zoom_at(d / self.last_d, c);
                    }
                    self.view.pan_by(dx, dy);
                    out.push(Action::ViewChanged);
                } else {
                    if !self.scroll_primed {
                        self.scroll_primed = true;
                        out.push(self.mv(c));
                    }
                    self.scroll_acc.0 += dx;
                    self.scroll_acc.1 += dy;
                    let notch = self.cfg.notch_points;
                    let nx = (self.scroll_acc.0 / notch).trunc();
                    let ny = (self.scroll_acc.1 / notch).trunc();
                    self.scroll_acc.0 -= nx * notch;
                    self.scroll_acc.1 -= ny * notch;
                    if nx != 0.0 || ny != 0.0 {
                        // Content follows the fingers: fingers down = view moves up = wheel up (+dy);
                        // fingers right = wheel left (-dx).
                        out.push(Action::Input(InputEvent::Scroll {
                            dx: (-nx).clamp(-1000.0, 1000.0) as i16,
                            dy: ny.clamp(-1000.0, 1000.0) as i16,
                        }));
                    }
                }
                self.last_c = c;
                self.last_d = d;
            }
            (n, Mode::ViewPan) if n >= 3 || self.max_fingers == 1 => {
                let c = centroid(&self.fingers);
                self.view.pan_by(c.0 - self.last_c.0, c.1 - self.last_c.1);
                self.last_c = c;
                out.push(Action::ViewChanged);
            }
            _ => {}
        }
    }

    fn on_last_lift(&mut self, t: u64, cancel: bool, out: &mut Vec<Action>) {
        if self.button_down {
            let p = self.fingers[0].cur;
            if !cancel {
                out.push(self.mv(p));
            }
            self.button(false, out);
            return;
        }
        if cancel || self.mode != Mode::Undecided || self.moved {
            return;
        }
        let held = t.saturating_sub(self.start_t);
        match self.max_fingers {
            1 => {
                let p = self.fingers[0].cur;
                let Some(mut n) = self.view.norm(p) else { return };
                // The second case: a long press that ended before `tick` noticed it.
                if self.right_once || held >= self.cfg.long_press_ms {
                    return self.right_click(n, out);
                }
                if let Some((lt, lp, ln)) = self.last_tap {
                    if t.saturating_sub(lt) <= self.cfg.double_tap_ms && dist(lp, p) <= self.cfg.double_tap_dist {
                        n = ln;
                    }
                }
                self.last_tap = Some((t, p, n));
                out.push(Action::Input(InputEvent::MouseMove { x: n.0, y: n.1 }));
                self.button(true, out);
                self.button(false, out);
            }
            2 if held <= self.cfg.tap_max_ms => {
                if let Some(n) = self.view.norm(self.last_c) {
                    self.right_click(n, out);
                }
            }
            _ => {}
        }
    }

    /// Call every ~50 ms while a finger is down, with the current time.
    pub fn tick(&mut self, now_ms: u64) -> Vec<Action> {
        let mut out = Vec::new();
        if self.fingers.len() != 1 || self.max_fingers != 1 || self.mode != Mode::Undecided {
            return out;
        }
        if self.moved {
            self.start_one_finger_drag(now_ms, &mut out);
        } else if now_ms.saturating_sub(self.start_t) >= self.cfg.long_press_ms {
            self.mode = Mode::Dead;
            if let Some(n) = self.view.norm(self.fingers[0].cur) {
                self.right_click(n, &mut out);
            }
        }
        out
    }

    /// True while a drag holds the left button (UI may show feedback).
    pub fn dragging(&self) -> bool {
        self.button_down
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VP: (f32, f32, f32, f32) = (0.0, 0.0, 400.0, 800.0);

    fn g() -> Gestures {
        // Screen 1920x1080 in a 400x800 portrait viewport: fit scale = 400/1920.
        Gestures::new(VP, (1920, 1080))
    }
    fn ev(id: u64, phase: Phase, x: f32, y: f32, t: u64) -> TouchEvent {
        TouchEvent { id, phase, x, y, t_ms: t }
    }
    fn inputs(a: &[Action]) -> Vec<InputEvent> {
        a.iter().filter_map(|a| if let Action::Input(i) = a { Some(i.clone()) } else { None }).collect()
    }
    fn btn(b: MouseButton, down: bool) -> InputEvent {
        InputEvent::MouseButton { button: b, down }
    }

    #[test]
    fn norm_matches_viewer_rs_arithmetic() {
        let v = ViewXf::new((0.0, 0.0, 1920.0, 1080.0), (1920, 1080));
        assert_eq!(v.norm((0.0, 0.0)), Some((0, 0)));
        // last pixel maps to NORM_MAX, as in viewer.rs (v / (full - 1)).
        assert_eq!(v.norm((1919.5, 1079.5)), Some((NORM_MAX, NORM_MAX)));
        let (x, _) = v.norm((960.0, 540.0)).unwrap();
        assert_eq!(x, ((960.0f32 / 1919.0) * NORM_MAX as f32).round() as u16);
        assert_eq!(v.norm((1920.0, 10.0)), None);
        assert_eq!(v.norm((-1.0, 10.0)), None);
    }

    #[test]
    fn letterbox_is_not_clickable() {
        let v = ViewXf::new(VP, (1920, 1080));
        // picture is 400 x 225 centred vertically: y 287.5..512.5
        assert!(v.norm((200.0, 100.0)).is_none());
        assert!(v.norm((200.0, 400.0)).is_some());
        let (_, ny) = v.norm_clamped((200.0, 100.0));
        assert_eq!(ny, 0);
    }

    #[test]
    fn tap_is_left_click() {
        let mut g = g();
        assert!(g.touch(ev(1, Phase::Began, 200.0, 400.0, 0)).is_empty());
        let a = g.touch(ev(1, Phase::Ended, 201.0, 401.0, 120));
        let want = g.view().norm((201.0, 401.0)).unwrap();
        assert_eq!(
            inputs(&a),
            vec![
                InputEvent::MouseMove { x: want.0, y: want.1 },
                btn(MouseButton::Left, true),
                btn(MouseButton::Left, false)
            ]
        );
    }

    #[test]
    fn slow_touch_is_a_tap_until_it_is_a_long_press() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 200.0, 400.0, 0));
        assert!(inputs(&g.touch(ev(1, Phase::Ended, 200.0, 400.0, 450))).contains(&btn(MouseButton::Left, true)));
        g.touch(ev(1, Phase::Began, 200.0, 400.0, 2000));
        let a = inputs(&g.touch(ev(1, Phase::Ended, 200.0, 400.0, 2600)));
        assert!(a.contains(&btn(MouseButton::Right, true)), "tick was late: {a:?}");
    }

    #[test]
    fn tap_outside_picture_does_nothing() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 200.0, 50.0, 0));
        assert!(g.touch(ev(1, Phase::Ended, 200.0, 50.0, 80)).is_empty());
    }

    #[test]
    fn double_tap_snaps_to_first_point() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 200.0, 400.0, 0));
        let a = g.touch(ev(1, Phase::Ended, 200.0, 400.0, 60));
        g.touch(ev(1, Phase::Began, 207.0, 404.0, 200));
        let b = g.touch(ev(1, Phase::Ended, 207.0, 404.0, 260));
        assert_eq!(inputs(&a), inputs(&b));
    }

    #[test]
    fn drag_presses_where_the_finger_landed() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 100.0, 400.0, 0));
        assert!(g.touch(ev(1, Phase::Moved, 105.0, 400.0, 20)).is_empty(), "inside slop");
        assert!(g.touch(ev(1, Phase::Moved, 150.0, 400.0, 40)).is_empty(), "a second finger may still come");
        let mv = |g: &Gestures, x| {
            let (x, y) = g.view().norm_clamped((x, 400.0));
            InputEvent::MouseMove { x, y }
        };
        let a = g.touch(ev(1, Phase::Moved, 160.0, 400.0, 130));
        assert_eq!(inputs(&a), vec![mv(&g, 100.0), btn(MouseButton::Left, true), mv(&g, 160.0)]);
        assert!(g.dragging());
        assert!(g.tick(900).is_empty(), "no long press while dragging");
        let e = g.touch(ev(1, Phase::Ended, 170.0, 400.0, 950));
        assert_eq!(inputs(&e), vec![mv(&g, 170.0), btn(MouseButton::Left, false)]);
        assert!(!g.dragging());
    }

    #[test]
    fn drag_that_stops_early_starts_on_tick_and_not_from_the_margin() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 100.0, 400.0, 0));
        g.touch(ev(1, Phase::Moved, 150.0, 400.0, 40));
        assert_eq!(inputs(&g.tick(150)).len(), 3);
        g.touch(ev(1, Phase::Ended, 150.0, 400.0, 200));
        g.touch(ev(2, Phase::Began, 100.0, 50.0, 1000));
        assert!(g.touch(ev(2, Phase::Moved, 100.0, 400.0, 1300)).is_empty());
        assert!(g.touch(ev(2, Phase::Ended, 100.0, 400.0, 1400)).is_empty());
    }

    #[test]
    fn long_press_is_one_right_click() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 100.0, 400.0, 0));
        assert!(g.tick(300).is_empty());
        let a = inputs(&g.tick(500));
        assert!(matches!(a[..], [InputEvent::MouseMove { .. }, InputEvent::MouseButton { button: MouseButton::Right, down: true }, InputEvent::MouseButton { button: MouseButton::Right, down: false }]));
        assert!(g.tick(600).is_empty(), "fires once");
        assert!(g.touch(ev(1, Phase::Moved, 180.0, 420.0, 700)).is_empty());
        assert!(g.touch(ev(1, Phase::Ended, 180.0, 420.0, 800)).is_empty());
    }

    #[test]
    fn right_once_applies_to_one_tap() {
        let mut g = g();
        g.right_once = true;
        g.touch(ev(1, Phase::Began, 100.0, 400.0, 0));
        assert!(inputs(&g.touch(ev(1, Phase::Ended, 100.0, 400.0, 50))).contains(&btn(MouseButton::Right, true)));
        assert!(!g.right_once);
        g.touch(ev(1, Phase::Began, 100.0, 400.0, 100));
        assert!(inputs(&g.touch(ev(1, Phase::Ended, 100.0, 400.0, 150))).contains(&btn(MouseButton::Left, true)));
    }

    #[test]
    fn pan_mode_moves_the_view_with_one_finger_and_still_clicks() {
        let mut g = g();
        g.pan_mode = true;
        g.view_mut().zoom_at(4.0, (200.0, 400.0));
        let o = g.view().origin;
        g.touch(ev(1, Phase::Began, 100.0, 400.0, 0));
        let mut all = g.touch(ev(1, Phase::Moved, 120.0, 400.0, 20));
        all.extend(g.touch(ev(1, Phase::Moved, 180.0, 400.0, 40)));
        all.extend(g.touch(ev(1, Phase::Ended, 180.0, 400.0, 60)));
        assert_eq!(all, vec![Action::ViewChanged], "nothing for the host");
        assert!(g.view().origin.0 < o.0);
        g.touch(ev(1, Phase::Began, 100.0, 400.0, 1000));
        assert_eq!(inputs(&g.touch(ev(1, Phase::Ended, 100.0, 400.0, 1050))).len(), 3);
    }

    #[test]
    fn two_finger_drag_when_zoomed_pans_or_scrolls_by_mode() {
        for pan_mode in [false, true] {
            let mut g = g();
            g.pan_mode = pan_mode;
            g.view_mut().zoom_at(4.0, (200.0, 400.0));
            let o = g.view().origin;
            g.touch(ev(1, Phase::Began, 150.0, 300.0, 0));
            g.touch(ev(2, Phase::Began, 250.0, 300.0, 5));
            let mut all = Vec::new();
            for i in 1..=6 {
                let y = 300.0 + 20.0 * i as f32;
                all.extend(g.touch_batch(&[ev(1, Phase::Moved, 150.0, y, 10 * i), ev(2, Phase::Moved, 250.0, y, 10 * i)]));
            }
            assert_eq!(inputs(&all).is_empty(), !pan_mode);
            assert_eq!(g.view().origin != o, !pan_mode);
        }
    }

    #[test]
    fn second_finger_releases_a_held_drag() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 100.0, 400.0, 0));
        g.touch(ev(1, Phase::Moved, 150.0, 400.0, 200));
        assert!(g.dragging());
        let a = g.touch(ev(2, Phase::Began, 200.0, 400.0, 700));
        assert_eq!(inputs(&a), vec![btn(MouseButton::Left, false)]);
        assert!(!g.dragging());
    }

    #[test]
    fn rotation_refits_and_keyboard_does_not() {
        let mut v = ViewXf::new((0.0, 0.0, 900.0, 400.0), (1920, 1080));
        let scale = v.scale;
        v.set_viewport((0.0, 0.0, 900.0, 200.0), true);
        assert_eq!(v.scale, scale, "keyboard keeps the scale");
        v.center_on((NORM_MAX / 2, NORM_MAX));
        assert!((v.origin.1 + 200.0 / v.scale - 1080.0).abs() < 0.1, "bottom edge visible");
        v.set_viewport((0.0, 0.0, 900.0, 400.0), true);
        assert!(!v.zoomed());
        v.set_viewport((0.0, 0.0, 400.0, 900.0), false);
        assert!(!v.zoomed() && v.scale < scale, "still the whole screen");
        v.zoom_at(2.0, (200.0, 450.0));
        v.set_viewport((0.0, 0.0, 900.0, 400.0), false);
        assert!(v.zoom_factor() >= 1.0);
        v.set_screen((1280, 800));
        assert!(!v.zoomed() && v.screen == (1280.0, 800.0));
    }

    #[test]
    fn two_finger_tap_is_right_click() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 150.0, 400.0, 0));
        g.touch(ev(2, Phase::Began, 250.0, 400.0, 10));
        assert!(g.touch(ev(1, Phase::Ended, 150.0, 400.0, 90)).is_empty());
        let a = g.touch(ev(2, Phase::Ended, 250.0, 400.0, 100));
        let want = g.view().norm((200.0, 400.0)).unwrap();
        assert_eq!(
            inputs(&a),
            vec![
                InputEvent::MouseMove { x: want.0, y: want.1 },
                btn(MouseButton::Right, true),
                btn(MouseButton::Right, false)
            ]
        );
    }

    #[test]
    fn two_finger_pan_scrolls_content_with_fingers() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 150.0, 300.0, 0));
        g.touch(ev(2, Phase::Began, 250.0, 300.0, 5));
        let mut all = Vec::new();
        // fingers drag down 120 points in steps of 20 (same spread)
        for i in 1..=6 {
            let y = 300.0 + 20.0 * i as f32;
            all.extend(g.touch(ev(1, Phase::Moved, 150.0, y, 10 * i)));
            all.extend(g.touch(ev(2, Phase::Moved, 250.0, y, 10 * i)));
        }
        let ins = inputs(&all);
        assert!(matches!(ins[0], InputEvent::MouseMove { .. }), "pointer goes under the fingers first");
        let total: i32 = ins.iter().map(|i| if let InputEvent::Scroll { dy, dx } = i { assert_eq!(*dx, 0); *dy as i32 } else { 0 }).sum();
        // the first 10..20 points are consumed by the slop, so expect 2 notches of 40 from the remaining ~100
        assert!((2..=3).contains(&total), "total notches {total}");
        assert!(g.touch(ev(1, Phase::Ended, 150.0, 420.0, 200)).is_empty());
        assert!(g.touch(ev(2, Phase::Ended, 250.0, 420.0, 210)).is_empty(), "no right click after a pan");
    }

    #[test]
    fn two_finger_pan_up_scrolls_down() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 150.0, 500.0, 0));
        g.touch(ev(2, Phase::Began, 250.0, 500.0, 0));
        let mut all = Vec::new();
        for i in 1..=8 {
            let y = 500.0 - 20.0 * i as f32;
            all.extend(g.touch(ev(1, Phase::Moved, 150.0, y, 10 * i)));
            all.extend(g.touch(ev(2, Phase::Moved, 250.0, y, 10 * i)));
        }
        let sum: i32 = inputs(&all).iter().map(|i| if let InputEvent::Scroll { dy, .. } = i { *dy as i32 } else { 0 }).sum();
        assert!(sum < 0, "fingers up scroll down, got {sum}");
    }

    #[test]
    fn pinch_zooms_locally_and_sends_nothing() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 150.0, 400.0, 0));
        g.touch(ev(2, Phase::Began, 250.0, 400.0, 0));
        let before = g.view().zoom_factor();
        assert!((before - 1.0).abs() < 1e-4);
        let mut all = Vec::new();
        for i in 1..=10 {
            let d = 20.0 * i as f32;
            all.extend(g.touch_batch(&[
                ev(1, Phase::Moved, 150.0 - d, 400.0, 10 * i),
                ev(2, Phase::Moved, 250.0 + d, 400.0, 10 * i),
            ]));
        }
        assert!(inputs(&all).is_empty(), "pinch must not reach the host");
        assert!(all.contains(&Action::ViewChanged));
        assert!(g.view().zoom_factor() > 1.5, "zoom {}", g.view().zoom_factor());
        // the content under the pinch centre stays put
        let c = g.view().to_screen((200.0, 400.0));
        assert!((c.0 - 960.0).abs() < 20.0 && (c.1 - 540.0).abs() < 20.0, "{c:?}");
    }

    #[test]
    fn zoom_is_clamped_and_pan_stays_in_bounds() {
        let mut v = ViewXf::new(VP, (1920, 1080));
        v.zoom_at(1000.0, (200.0, 400.0));
        assert!((v.zoom_factor() - 8.0).abs() < 1e-3);
        v.pan_by(1e6, 1e6);
        assert!(v.origin.0 >= 0.0 && v.origin.1 >= 0.0);
        v.pan_by(-1e6, -1e6);
        let vis = (VP.2 / v.scale, VP.3 / v.scale);
        assert!((v.origin.0 + vis.0 - 1920.0).abs() < 1e-2 || v.origin.0 + vis.0 <= 1920.0 + 1e-2);
        v.zoom_at(1e-6, (200.0, 400.0));
        assert!((v.zoom_factor() - 1.0).abs() < 1e-4, "cannot zoom out past fit");
        v.zoom_at(f32::NAN, (0.0, 0.0));
        assert!((v.zoom_factor() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn zoomed_view_maps_taps_to_the_zoomed_region() {
        let mut g = g();
        g.view_mut().zoom_at(4.0, (200.0, 400.0));
        let n = g.view().norm((200.0, 400.0)).unwrap();
        // centre of the picture stays at the centre
        assert!((n.0 as i32 - (NORM_MAX / 2) as i32).abs() < 200, "{n:?}");
        let (x, y, w, h) = g.view().visible_norm();
        assert!(w < NORM_MAX / 3 && h > 0 && x > 0 && y > 0, "{x} {y} {w} {h}");
    }

    #[test]
    fn three_finger_drag_pans_view_only() {
        let mut g = g();
        g.view_mut().zoom_at(4.0, (200.0, 400.0));
        let o = g.view().origin;
        for (i, x) in [100.0, 200.0, 300.0].into_iter().enumerate() {
            g.touch(ev(i as u64, Phase::Began, x, 400.0, 0));
        }
        let mut all = Vec::new();
        for (i, x) in [100.0, 200.0, 300.0].into_iter().enumerate() {
            all.extend(g.touch(ev(i as u64, Phase::Moved, x + 60.0, 400.0, 20)));
        }
        assert!(inputs(&all).is_empty());
        assert!(g.view().origin.0 < o.0, "content followed the fingers");
    }

    #[test]
    fn cancel_releases_button_and_resets() {
        let mut g = g();
        g.touch(ev(1, Phase::Began, 100.0, 400.0, 0));
        g.touch(ev(1, Phase::Moved, 150.0, 400.0, 600));
        let a = g.touch(ev(1, Phase::Cancelled, 100.0, 400.0, 700));
        assert_eq!(inputs(&a), vec![btn(MouseButton::Left, false)]);
        // a fresh tap works afterwards
        g.touch(ev(2, Phase::Began, 100.0, 400.0, 1000));
        assert_eq!(inputs(&g.touch(ev(2, Phase::Ended, 100.0, 400.0, 1050))).len(), 3);
    }

    #[test]
    fn stray_events_are_ignored() {
        let mut g = g();
        assert!(g.touch(ev(9, Phase::Moved, 1.0, 1.0, 0)).is_empty());
        assert!(g.touch(ev(9, Phase::Ended, 1.0, 1.0, 0)).is_empty());
        assert!(g.tick(10_000).is_empty());
    }
}
