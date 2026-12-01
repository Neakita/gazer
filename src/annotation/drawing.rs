use crate::annotation::State;
use egui::{
    Align, Align2, Color32, CursorIcon, PointerButton, Pos2, Rect, Response, Stroke, StrokeKind,
    TextStyle, Ui,
};
use itertools::Itertools;

#[derive(Default)]
pub(super) struct Drawer {
    draw_start: Pos2,
    objects: Vec<Object>,
    drag: Option<Drag>,
    last_pos: Pos2,
}

impl Drawer {
    fn drag(&mut self, ui: &Ui, response: &Response) {
        self.start_drag(ui, response);
        self.update_drag(response);
        end_drag(response, &mut self.drag);
    }

    fn start_drag(&mut self, ui: &Ui, response: &Response) {
        let Some(pos) = response.hover_pos() else {
            return;
        };
        if let Some((index, bounding)) = self
            .objects
            .iter()
            .map(|object| object.bounding)
            .enumerate()
            .filter(|(_, rect)| contains(*rect, pos))
            .min_by(|(_, a), (_, b)| a.area().partial_cmp(&b.area()).unwrap())
        {
            let horizontal = Strip::from_rect_pos(bounding.left(), bounding.right(), pos.x);
            let vertical = Strip::from_rect_pos(bounding.top(), bounding.bottom(), pos.y);
            ui.set_cursor_icon(Strip::cursor([horizontal, vertical]));
            if response.drag_started_by(PointerButton::Primary) {
                self.drag = Some(Drag {
                    index,
                    movables: Strip::movables(horizontal, vertical),
                    coords: [
                        bounding.left(),
                        bounding.top(),
                        bounding.right(),
                        bounding.bottom(),
                    ],
                });
            }
        }
    }

    fn update_drag(&mut self, response: &Response) {
        if response.dragged_by(PointerButton::Primary)
            && let Some(drag) = &mut self.drag
        {
            let delta = response.drag_delta();
            let coords = drag
                .movables
                .iter()
                .copied()
                .zip(drag.coords)
                .zip([delta.x, delta.y, delta.x, delta.y])
                .map(|((movable, mut coord), delta)| {
                    if movable {
                        coord += delta;
                    }
                    coord
                })
                .collect_array::<4>()
                .unwrap();
            drag.coords.clone_from(&coords);
            let [x1, y1, x2, y2] = coords;
            self.objects[drag.index].bounding =
                Rect::from_two_pos(Pos2::new(x1, y1), Pos2::new(x2, y2));
        }
    }
}

#[derive(Clone, Copy)]
struct Object {
    bounding: Rect,
    class: usize,
}

struct Drag {
    coords: [f32; 4],
    movables: [bool; 4],
    index: usize,
}

impl State {
    pub(super) fn drawer_update(&mut self, response: &Response, ui: &Ui) {
        if let Some(pos) = response.hover_pos() {
            self.drawer.last_pos = pos;
        }
        self.draw(ui, response);
        self.drawer.drag(ui, response);
        self.display_objects(ui);
    }

    fn draw(&mut self, ui: &Ui, response: &Response) {
        start_draw(response, &mut self.drawer.draw_start);
        update_draw(ui, response, self.drawer.draw_start);
        self.end_draw(response);
    }

    fn display_objects(&self, ui: &Ui) {
        let objects = &self.drawer.objects;
        let painter = ui.painter();
        let color = Color32::from_rgb(255, 10, 10);
        for Object { bounding, class } in objects.iter().copied() {
            painter.rect_stroke(bounding, 0.0, Stroke::new(1.0, color), StrokeKind::Middle);
            let class = &self.tooling.classes[class];
            painter.text(
                bounding.left_top(),
                Align2::new(Align::Min, Align::Min),
                class,
                TextStyle::Heading.resolve(&ui.global_style()),
                color,
            );
        }
    }

    fn end_draw(&mut self, response: &Response) {
        if response.drag_stopped_by(PointerButton::Secondary) {
            let bounding = Rect::from_two_pos(
                self.drawer.draw_start,
                response.hover_pos().unwrap_or(self.drawer.last_pos),
            );
            if self.view.requested_texture.is_some() {
                return;
            }
            let Some((_, texture)) = self.view.loaded_texture else {
                return;
            };
            let size = texture.size;
            let bounding = bounding.intersect(Rect::from_min_size(Pos2::ZERO, size));
            if bounding.area() < 50.0 {
                return;
            }
            let object = Object {
                bounding,
                class: self.tooling.selected_class,
            };
            self.drawer.objects.push(object);
        }
    }
}

fn end_drag(response: &Response, drag: &mut Option<Drag>) {
    if response.drag_stopped_by(PointerButton::Primary) {
        *drag = None;
    }
}

fn start_draw(response: &Response, pos: &mut Pos2) {
    if response.drag_started_by(PointerButton::Secondary) {
        *pos = response.hover_pos().unwrap();
    }
}

fn update_draw(ui: &Ui, response: &Response, draw_start: Pos2) {
    if !response.dragged_by(PointerButton::Secondary) {
        return;
    }
    let painter = ui.painter();
    let rect = Rect::from_two_pos(draw_start, response.hover_pos().unwrap());
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0, Color32::from_rgb(255, 10, 10)),
        StrokeKind::Middle,
    );
}

fn contains(rect: Rect, pos: Pos2) -> bool {
    pos.x >= rect.left() - TOLERANCE
        && pos.x <= rect.right() + TOLERANCE
        && pos.y >= rect.top() - TOLERANCE
        && pos.y <= rect.bottom() + TOLERANCE
}

const TOLERANCE: f32 = 4.0;

#[derive(Clone, Copy)]
enum Strip {
    Low,
    Middle,
    High,
}

impl Strip {
    fn from_rect_pos(low: f32, high: f32, pos: f32) -> Self {
        if pos < low + TOLERANCE {
            Self::Low
        } else if pos > high - TOLERANCE {
            Self::High
        } else {
            Self::Middle
        }
    }

    fn cursor(strips: [Strip; 2]) -> CursorIcon {
        match strips {
            [Strip::Low, Strip::Low] => CursorIcon::ResizeNorthWest,
            [Strip::Low, Strip::Middle] => CursorIcon::ResizeWest,
            [Strip::Low, Strip::High] => CursorIcon::ResizeSouthWest,
            [Strip::Middle, Strip::Low] => CursorIcon::ResizeNorth,
            [Strip::Middle, Strip::Middle] => CursorIcon::Grab,
            [Strip::Middle, Strip::High] => CursorIcon::ResizeSouth,
            [Strip::High, Strip::Low] => CursorIcon::ResizeNorthEast,
            [Strip::High, Strip::Middle] => CursorIcon::ResizeEast,
            [Strip::High, Strip::High] => CursorIcon::ResizeSouthEast,
        }
    }

    fn movables(horizontal: Self, vertical: Self) -> [bool; 4] {
        let [left, right] = Self::axis_movables(horizontal, vertical);
        let [top, bottom] = Self::axis_movables(vertical, horizontal);
        [left, top, right, bottom]
    }

    fn axis_movables(self, other: Self) -> [bool; 2] {
        match self {
            Strip::Low => [true, false],
            Strip::Middle if matches!(other, Self::Middle) => [true, true],
            Strip::Middle => [false, false],
            Strip::High => [false, true],
        }
    }
}
