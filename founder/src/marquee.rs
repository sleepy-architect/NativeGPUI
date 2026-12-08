use std::collections::HashSet;
use std::hash::Hash;
use std::time::Instant;

use gpui::{
    BorderStyle, Bounds, Context, DispatchPhase, Entity, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollHandle, SharedString, Window, canvas, div,
    point, prelude::*, px, quad, size,
};
use native_gpui::tokens::{SystemColor, system_color};

use crate::app::FinderDemo;
use crate::view::{COLUMN_VIEW, GALLERY_VIEW, ICON_VIEW, LIST_VIEW};

const ARM: f32 = 3.;
const EDGE: f32 = 28.;
const RATE: f32 = 900.;
const FILL: f32 = 0.22;
const STROKE: f32 = 0.85;
const ROW_SPAN: f32 = 1.0e6;

/// Axis-aligned box. `x` and `y` are the top-left; `w` and `h` are never negative.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub(crate) fn between(a: (f32, f32), b: (f32, f32)) -> Self {
        let (x0, x1) = if a.0 <= b.0 { (a.0, b.0) } else { (b.0, a.0) };
        let (y0, y1) = if a.1 <= b.1 { (a.1, b.1) } else { (b.1, a.1) };
        Self {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }

    pub(crate) fn contains(self, at: (f32, f32)) -> bool {
        at.0 >= self.x && at.0 < self.x + self.w && at.1 >= self.y && at.1 < self.y + self.h
    }

    fn intersects(self, other: Self) -> bool {
        self.x <= other.x + other.w
            && other.x <= self.x + self.w
            && self.y <= other.y + other.h
            && other.y <= self.y + self.h
    }

    fn right(self) -> f32 {
        self.x + self.w
    }

    fn bottom(self) -> f32 {
        self.y + self.h
    }
}

/// A list or column row, wide enough that any horizontal slice of it counts.
pub(crate) fn row_band(y: f32, height: f32) -> Rect {
    Rect {
        x: -ROW_SPAN,
        y,
        w: ROW_SPAN * 2.,
        h: height,
    }
}

/// Indices `band` touches, top to bottom then left to right. A band with no area touches nothing.
pub(crate) fn touched(band: Rect, items: &[Rect]) -> Vec<usize> {
    if band.w <= 0. || band.h <= 0. {
        return Vec::new();
    }
    let mut hits: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| band.intersects(**item))
        .map(|(index, _)| index)
        .collect();
    hits.sort_by(|&left, &right| {
        let (a, b) = (items[left], items[right]);
        a.y.total_cmp(&b.y)
            .then(a.x.total_cmp(&b.x))
            .then(left.cmp(&right))
    });
    hits
}

/// The part of `band` inside `view`.
pub(crate) fn clip(band: Rect, view: Rect) -> Option<Rect> {
    let x0 = band.x.max(view.x);
    let y0 = band.y.max(view.y);
    let x1 = band.right().min(view.right());
    let y1 = band.bottom().min(view.bottom());
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

/// `-1.0..=1.0`. Positive when `pointer` is in the end edge and the content should move that way.
pub(crate) fn edge_speed(pointer: f32, start: f32, span: f32, edge: f32) -> f32 {
    if span <= 0. || edge <= 0. {
        return 0.;
    }
    let into_start = (start + edge - pointer).clamp(0., edge);
    let into_end = (pointer - (start + span - edge)).clamp(0., edge);
    (into_end - into_start) / edge
}

/// Scroll offset, kept in `-max..=0`. `delta` is how far the content moves toward larger coordinates.
pub(crate) fn scroll_by(offset: f32, max: f32, delta: f32) -> f32 {
    (offset - delta).clamp(-max.max(0.), 0.)
}

/// `base` is the selection held with Shift or Command. Without it the band replaces the selection.
pub(crate) fn merged<T>(base: Option<&HashSet<T>>, hits: impl IntoIterator<Item = T>) -> HashSet<T>
where
    T: Clone + Eq + Hash,
{
    let mut chosen = base.cloned().unwrap_or_default();
    chosen.extend(hits);
    chosen
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Place {
    Icons,
    List,
    Strip,
    Column(usize),
}

pub(crate) struct Gesture {
    place: Place,
    origin: (f32, f32),
    current: (f32, f32),
    pressed: (f32, f32),
    base: Option<HashSet<SharedString>>,
    armed: bool,
    nudged: Option<Instant>,
}

struct Space {
    origin: (f32, f32),
    offset: (f32, f32),
    shift: (f32, f32),
    view: Rect,
}

impl Space {
    fn content(&self, window: (f32, f32)) -> (f32, f32) {
        (
            window.0 - self.origin.0 - self.offset.0 - self.shift.0,
            window.1 - self.origin.1 - self.offset.1 - self.shift.1,
        )
    }

    fn window(&self, content: (f32, f32)) -> (f32, f32) {
        (
            content.0 + self.origin.0 + self.offset.0 + self.shift.0,
            content.1 + self.origin.1 + self.offset.1 + self.shift.1,
        )
    }
}

fn pair(at: Point<Pixels>) -> (f32, f32) {
    (f32::from(at.x), f32::from(at.y))
}

fn space_of(handle: &ScrollHandle, shift: (f32, f32)) -> Space {
    let bounds = handle.bounds();
    let offset = handle.offset();
    Space {
        origin: pair(bounds.origin),
        offset: pair(offset),
        shift,
        view: Rect {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            w: f32::from(bounds.size.width),
            h: f32::from(bounds.size.height),
        },
    }
}

impl FinderDemo {
    pub(crate) fn marquee_is(&self, place: Place) -> bool {
        self.marquee
            .as_ref()
            .is_some_and(|gesture| gesture.place == place)
    }

    pub(crate) fn begin_marquee(
        &mut self,
        place: Place,
        at: Point<Pixels>,
        modifiers: &gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self.space(place) else {
            return;
        };
        let content = space.content(pair(at));
        if self.on_item(place, content) {
            return;
        }
        let pressed = pair(at);
        let same_press = self.marquee.as_ref().is_some_and(|gesture| {
            gesture.armed
                && (gesture.pressed.0 - pressed.0).abs() <= 1.
                && (gesture.pressed.1 - pressed.1).abs() <= 1.
        });
        if same_press {
            return;
        }
        let additive = modifiers.shift || modifiers.platform;
        let base = if additive {
            Some(self.selected.iter().cloned().collect())
        } else {
            self.deselect();
            None
        };
        self.marquee = Some(Gesture {
            place,
            origin: content,
            current: content,
            pressed,
            base,
            armed: false,
            nudged: None,
        });
        cx.notify();
    }

    pub(crate) fn settle_marquee(&mut self, window: &mut Window) {
        let Some(gesture) = &self.marquee else {
            return;
        };
        if !self.place_open(gesture.place) {
            self.marquee = None;
            return;
        }
        if !gesture.armed {
            return;
        }
        let place = gesture.place;
        let now = Instant::now();
        let dt = gesture
            .nudged
            .map(|then| (now - then).as_secs_f32())
            .unwrap_or(0.)
            .clamp(0., 0.05);
        if let Some(gesture) = &mut self.marquee {
            gesture.nudged = Some(now);
        }
        let pointer = pair(window.mouse_position());
        let (changed, more) = self.nudge(place, pointer, dt);
        if more {
            window.request_animation_frame();
        }
        if !changed {
            return;
        }
        if let Some(current) = self.space(place).map(|space| space.content(pointer)) {
            if let Some(gesture) = &mut self.marquee {
                gesture.current = current;
            }
        }
        self.apply_marquee();
    }

    fn drag_marquee(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.marquee.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) || cx.has_active_drag() {
            self.marquee = None;
            cx.notify();
            return;
        }
        let pressed = self.marquee.as_ref().map(|gesture| gesture.pressed);
        let Some(pressed) = pressed else {
            return;
        };
        let at = pair(event.position);
        let place = self.marquee.as_ref().map(|gesture| gesture.place);
        let Some(place) = place else {
            return;
        };
        let armed = self.marquee.as_ref().is_some_and(|gesture| gesture.armed)
            || (at.0 - pressed.0).hypot(at.1 - pressed.1) >= ARM;
        if !armed {
            return;
        }
        let Some(current) = self.space(place).map(|space| space.content(at)) else {
            return;
        };
        if let Some(gesture) = &mut self.marquee {
            gesture.armed = true;
            gesture.current = current;
        }
        self.apply_marquee();
        cx.notify();
    }

    fn end_marquee(&mut self, cx: &mut Context<Self>) {
        if self.marquee.take().is_some() {
            cx.notify();
        }
    }

    fn apply_marquee(&mut self) {
        let (place, band, base) = {
            let Some(gesture) = &self.marquee else {
                return;
            };
            if !gesture.armed {
                return;
            }
            (
                gesture.place,
                Rect::between(gesture.origin, gesture.current),
                gesture.base.clone(),
            )
        };
        let items = self.marquee_items(place);
        let rects: Vec<Rect> = items.iter().map(|(rect, _)| *rect).collect();
        let keys: Vec<SharedString> = touched(band, &rects)
            .into_iter()
            .map(|index| items[index].1.clone())
            .collect();
        let first = keys.first().cloned();
        let last = keys.last().cloned();
        let next = merged(base.as_ref(), keys);
        if !same_keys(&self.selected, &next) {
            self.selected = next.into_iter().collect();
        }
        if base.is_none() {
            self.anchor = first;
            self.cursor = last;
        } else if let Some(last) = last {
            self.cursor = Some(last);
        }
    }

    fn on_item(&self, place: Place, at: (f32, f32)) -> bool {
        self.marquee_items(place)
            .iter()
            .any(|(rect, _)| rect.contains(at))
    }

    fn marquee_items(&self, place: Place) -> Vec<(Rect, SharedString)> {
        match place {
            Place::Icons => self.icon_marquee_items(),
            Place::List => self.list_marquee_items(),
            Place::Strip => self.strip_marquee_items(),
            Place::Column(index) => self.column_marquee_items(index),
        }
    }

    fn place_open(&self, place: Place) -> bool {
        if self.airdrop_shown() {
            return false;
        }
        match place {
            Place::Icons => self.view == ICON_VIEW,
            Place::List => self.view == LIST_VIEW,
            Place::Strip => self.view == GALLERY_VIEW,
            Place::Column(index) => self.view == COLUMN_VIEW && index < self.column_scrolls.len(),
        }
    }

    fn space(&self, place: Place) -> Option<Space> {
        let shift = match place {
            Place::Icons => pair(self.icon_shift()),
            Place::List => (0., f32::from(self.bands.rows.shown().y)),
            Place::Strip => (f32::from(self.bands.strip.shown().x), 0.),
            Place::Column(index) => (
                0.,
                self.bands
                    .columns
                    .get(index)
                    .map(|band| f32::from(band.shown().y))
                    .unwrap_or(0.),
            ),
        };
        self.scroll_of(place).map(|handle| space_of(&handle, shift))
    }

    fn scroll_of(&self, place: Place) -> Option<ScrollHandle> {
        match place {
            Place::Icons => Some(self.icons.scroll.clone()),
            Place::List => Some(self.scroll.0.borrow().base_handle.clone()),
            Place::Strip => Some(self.strip.clone()),
            Place::Column(index) => Some(
                self.column_scrolls
                    .get(index)?
                    .0
                    .borrow()
                    .base_handle
                    .clone(),
            ),
        }
    }

    fn nudge(&self, place: Place, pointer: (f32, f32), dt: f32) -> (bool, bool) {
        let Some(handle) = self.scroll_of(place) else {
            return (false, false);
        };
        let (across, down) = match place {
            Place::Icons => (true, true),
            Place::List | Place::Column(_) => (false, true),
            Place::Strip => (true, false),
        };
        let bounds = handle.bounds();
        let offset = handle.offset();
        let max = handle.max_offset();
        let (ox, oy) = (f32::from(offset.x), f32::from(offset.y));
        let (mx, my) = (f32::from(max.x), f32::from(max.y));
        let (mut next_x, mut next_y) = (ox, oy);
        let mut more = false;
        if across {
            let speed = edge_speed(
                pointer.0,
                f32::from(bounds.origin.x),
                f32::from(bounds.size.width),
                EDGE,
            );
            next_x = scroll_by(ox, mx, speed * RATE * dt);
            more |= room(ox, mx, speed);
        }
        if down {
            let speed = edge_speed(
                pointer.1,
                f32::from(bounds.origin.y),
                f32::from(bounds.size.height),
                EDGE,
            );
            next_y = scroll_by(oy, my, speed * RATE * dt);
            more |= room(oy, my, speed);
        }
        let changed = next_x != ox || next_y != oy;
        if changed {
            handle.set_offset(point(px(next_x), px(next_y)));
        }
        (changed, more)
    }

    fn band_in_window(&self) -> Option<Rect> {
        let (place, origin, current, armed) = {
            let gesture = self.marquee.as_ref()?;
            (
                gesture.place,
                gesture.origin,
                gesture.current,
                gesture.armed,
            )
        };
        if !armed {
            return None;
        }
        let space = self.space(place)?;
        clip(
            Rect::between(space.window(origin), space.window(current)),
            space.view,
        )
    }
}

fn room(offset: f32, max: f32, speed: f32) -> bool {
    (speed > 0. && offset > -max + 0.5) || (speed < 0. && offset < -0.5)
}

fn same_keys(current: &HashSet<SharedString>, next: &HashSet<SharedString>) -> bool {
    current.len() == next.len() && current.iter().all(|key| next.contains(key))
}

pub(crate) fn layer(this: Entity<FinderDemo>) -> gpui::AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(
            canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    listen(this.clone(), window);
                    if let Some(band) = this.read(cx).band_in_window() {
                        paint_band(band, window);
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn listen(this: Entity<FinderDemo>, window: &mut Window) {
    let moved = this.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble {
            moved.update(cx, |this, cx| this.drag_marquee(event, cx));
        }
    });
    let up = this.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
            up.update(cx, |this, cx| this.end_marquee(cx));
        }
    });
    // A later press, not the one that opened this band. Matching the press point keeps a
    // handler that runs after `begin_marquee` from wiping the band it just started.
    let down = this;
    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
            let at = pair(event.position);
            down.update(cx, |this, cx| {
                let fresh = this.marquee.as_ref().is_some_and(|band| {
                    (band.pressed.0 - at.0).abs() <= 1. && (band.pressed.1 - at.1).abs() <= 1.
                });
                if this.marquee.is_some() && !fresh {
                    this.marquee = None;
                    cx.notify();
                }
            });
        }
    });
}

fn paint_band(band: Rect, window: &mut Window) {
    let accent = system_color(SystemColor::ControlAccent);
    window.paint_quad(quad(
        bounds_of(band),
        px(0.),
        accent.opacity(FILL),
        px(1.),
        accent.opacity(STROKE),
        BorderStyle::default(),
    ));
}

fn bounds_of(band: Rect) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(band.x), px(band.y)),
        size: size(px(band.w), px(band.h)),
    }
}

#[cfg(test)]
mod tests {
    use super::{EDGE, RATE, Rect, clip, edge_speed, merged, row_band, scroll_by, touched};

    fn at(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn a_drag_up_and_left_covers_the_same_box_as_one_down_and_right() {
        let down = Rect::between((10., 20.), (40., 50.));
        let up = Rect::between((40., 50.), (10., 20.));
        assert_eq!(down, up);
        assert_eq!(down, at(10., 20., 30., 30.));
    }

    #[test]
    fn the_band_selects_every_item_it_touches_and_drops_one_it_leaves() {
        let items = [
            at(0., 0., 40., 40.),
            at(50., 0., 40., 40.),
            at(0., 50., 40., 40.),
        ];
        let wide = Rect::between((30., 10.), (70., 30.));
        assert_eq!(touched(wide, &items), vec![0, 1]);
        let edge = Rect::between((40., 0.), (50., 10.));
        assert_eq!(touched(edge, &items), vec![0, 1]);
        let lower = Rect::between((0., 45.), (20., 70.));
        assert_eq!(touched(lower, &items), vec![2]);
        assert!(touched(Rect::between((200., 200.), (210., 210.)), &items).is_empty());
    }

    #[test]
    fn a_click_with_no_area_selects_nothing() {
        let items = [at(0., 0., 40., 40.)];
        assert!(touched(Rect::between((10., 10.), (10., 10.)), &items).is_empty());
    }

    #[test]
    fn hits_are_read_from_the_top_left_whatever_order_the_items_were_stored() {
        let items = [
            at(10., 30., 10., 10.),
            at(0., 0., 10., 10.),
            at(20., 0., 10., 10.),
        ];
        assert_eq!(
            touched(Rect::between((-1., -1.), (40., 50.)), &items),
            vec![1, 2, 0]
        );
    }

    #[test]
    fn a_short_band_still_hits_a_row_that_spans_the_view() {
        let rows = [row_band(0., 20.), row_band(20., 20.), row_band(40., 20.)];
        assert_eq!(
            touched(Rect::between((4., 18.), (12., 25.)), &rows),
            vec![0, 1]
        );
        assert_eq!(touched(Rect::between((4., 41.), (8., 60.)), &rows), vec![2]);
    }

    #[test]
    fn shift_keeps_the_selection_the_band_is_not_touching() {
        let kept: std::collections::HashSet<_> = ["a", "b"].into_iter().collect();
        let added = merged(Some(&kept), ["b", "c"]);
        assert_eq!(added.len(), 3);
        assert!(added.contains("a") && added.contains("c"));
        let replaced = merged(None, ["c"]);
        assert!(!replaced.contains("a"));
        assert!(replaced.contains("c"));
    }

    #[test]
    fn the_painted_band_is_cut_to_the_view() {
        let view = at(0., 0., 100., 80.);
        let hanging = clip(at(-10., 10., 30., 20.), view).unwrap();
        assert_eq!(hanging, at(0., 10., 20., 20.));
        assert!(clip(at(120., 0., 10., 10.), view).is_none());
        assert!(clip(at(10., 90., 10., 10.), view).is_none());
    }

    #[test]
    fn autoscroll_runs_toward_the_edge_under_the_pointer_and_stops_at_the_end() {
        assert_eq!(edge_speed(200., 0., 400., EDGE), 0.);
        assert_eq!(edge_speed(400., 0., 400., EDGE), 1.);
        assert_eq!(edge_speed(0., 0., 400., EDGE), -1.);
        assert_eq!(edge_speed(420., 0., 400., EDGE), 1.);
        let speed = edge_speed(400. - EDGE / 2., 0., 400., EDGE);
        assert!((speed - 0.5).abs() < 1e-5);
        let step = scroll_by(0., 500., speed * RATE * 0.1);
        assert!(step < -40. && step > -50.);
        assert_eq!(scroll_by(-500., 500., 80.), -500.);
        assert_eq!(scroll_by(0., 500., -80.), 0.);
        assert_eq!(scroll_by(-20., 500., -80.), 0.);
    }
}
