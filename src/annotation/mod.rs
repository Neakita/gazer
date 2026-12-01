use eframe::{Frame, NativeOptions};
use egui::{
    Align, Align2, Color32, ColorImage, Context, CursorIcon, ImageData, Key, Panel, PointerButton,
    Pos2, Rect, Response, ScrollArea, Sense, Spinner, Stroke, StrokeKind, TextEdit, TextStyle,
    TextureFilter, TextureId, TextureWrapMode, Ui, Vec2, ViewportBuilder, epaint::TextureManager,
    load::SizedTexture, mutex::RwLock,
};
use image::imageops::FilterType;
use itertools::Itertools;
use ringbuf::{
    HeapRb, SharedRb,
    storage::Heap,
    traits::{Consumer, Producer, Split},
    wrap::caching::Caching,
};
use rustc_hash::FxHashMap;
use std::{
    collections::hash_map::Entry,
    ffi::OsStr,
    fs, mem,
    ops::Range,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use tracing::instrument;

pub(super) fn run_gui() {
    let options = NativeOptions {
        viewport: ViewportBuilder::default().with_inner_size([640.0, 380.0]),
        ..NativeOptions::default()
    };
    eframe::run_native(
        "Gazer",
        options,
        Box::new(|cc| Ok(Box::new(State::new(&cc.egui_ctx)))),
    )
    .unwrap();
}

struct State {
    resolved_range: Range<usize>,
    textures: FxHashMap<usize, RequestedTexture>,

    requested_texture: Option<Arc<AtomicBool>>,
    loaded_texture: Option<(usize, SizedTexture)>,
    selected_image_index: Option<usize>,

    images_len: usize,

    worker: Worker,

    scene: Rect,

    draw_start: Pos2,
    objects: Vec<Object>,
    drag: Option<Drag>,
    last_pos: Pos2,

    new_class: String,
    classes: Vec<String>,
    selected_class: usize,
}

impl eframe::App for State {
    #[instrument(skip_all)]
    fn ui(&mut self, ui: &mut Ui, _frame: &mut Frame) {
        self.fetch_loaded_images();
        self.images(ui);

        Panel::right("tooling").resizable(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                let class_name = TextEdit::singleline(&mut self.new_class)
                    .desired_width(80.0)
                    .hint_text("New class");
                let enter_pressed = ui.add(class_name).lost_focus()
                    && ui.input(|input| input.key_pressed(Key::Enter));
                if (enter_pressed || ui.button("+").clicked()) && !self.new_class.is_empty() {
                    self.classes.push(mem::take(&mut self.new_class));
                }
            });
            for (index, class) in self.classes.iter().enumerate() {
                if !ui.egui_wants_keyboard_input()
                    && index < NUM_KEYS.len()
                    && ui.input(|input| input.key_pressed(NUM_KEYS[index]))
                {
                    self.selected_class = index;
                }
                ui.selectable_value(&mut self.selected_class, index, class);
            }
        });

        self.center(ui);
    }
}

impl State {
    fn new(context: &Context) -> Self {
        let extension: &OsStr = OsStr::new("png");
        let files = fs::read_dir(std::env::current_dir().unwrap())
            .unwrap()
            .flatten()
            .filter(|entry| Path::new(&entry.file_name()).extension() == Some(extension))
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        Self {
            resolved_range: Range::default(),
            textures: FxHashMap::default(),
            requested_texture: Option::default(),
            loaded_texture: Option::default(),
            selected_image_index: Option::default(),
            images_len: files.len(),
            worker: Worker::start(files, context.tex_manager(), context.clone()),
            scene: Rect::ZERO,
            draw_start: Pos2::default(),
            objects: Vec::default(),
            drag: Option::default(),
            last_pos: Pos2::default(),
            new_class: String::default(),
            classes: Vec::default(),
            selected_class: usize::default(),
        }
    }

    fn fetch_loaded_images(&mut self) {
        for (request, texture) in self.worker.load_responses.pop_iter() {
            if request.is_cancelled() {
                self.worker.free_requests.try_push(texture.id).unwrap();
                continue;
            }
            match request.size {
                ImageSize::Full => {
                    self.requested_texture = None;
                    if let Some((_, texture)) =
                        self.loaded_texture.replace((request.index, texture))
                    {
                        self.worker.free_requests.try_push(texture.id).unwrap();
                    }
                }
                ImageSize::Thumbnail => {
                    self.textures
                        .insert(request.index, RequestedTexture::Loaded(texture));
                }
            }
        }
    }

    fn images(&mut self, ui: &mut Ui) {
        Panel::left("images").resizable(false).show(ui, |ui| {
            ScrollArea::vertical().show_rows(ui, 200.0, self.images_len, |ui, range| {
                self.set_thumbnails_range(range.clone());
                let size = Vec2::new(ui.available_width(), 200.0);
                for index in range {
                    match self.textures[&index] {
                        RequestedTexture::Requested(_) => {
                            ui.add_sized(size, Spinner::new());
                        }
                        RequestedTexture::Loaded(texture) => {
                            let image = egui::Image::new(texture);
                            let button = egui::Button::new(image)
                                .selected(Some(index) == self.selected_image_index);
                            let response = ui.add_sized(size, button);
                            if response.clicked() {
                                let request = LoadRequest::new(index, ImageSize::Full);
                                if let Some(cancelled) = &self.requested_texture {
                                    cancelled.store(true, Ordering::Release);
                                }
                                self.requested_texture = Some(Arc::clone(&request.cancelled));
                                self.worker.load_requests.try_push(request).unwrap();
                            }
                        }
                    }
                }
            });
        });
    }

    fn set_thumbnails_range(&mut self, range: Range<usize>) {
        if self.resolved_range == range {
            return;
        }
        self.remove_textures_outside(&range);
        self.resolved_range.clone_from(&range);
        self.request_load(range);
    }

    fn remove_textures_outside(&mut self, range: &Range<usize>) {
        let resolved = &self.resolved_range;
        let before = resolved.start.min(range.start)..range.start;
        let after = range.end.min(resolved.end)..resolved.end;
        for texture in before
            .chain(after)
            .filter_map(|index| self.textures.remove(&index))
        {
            texture.cancel_or(|texture| self.worker.free_requests.try_push(texture.id).unwrap());
        }
    }

    fn request_load(&mut self, range: Range<usize>) {
        let requests = range
            .filter_map(|index| {
                let Entry::Vacant(entry) = self.textures.entry(index) else {
                    return None;
                };
                let request = LoadRequest::new(index, ImageSize::Thumbnail);
                let cancelled = Arc::clone(&request.cancelled);
                entry.insert(RequestedTexture::Requested(cancelled));
                Some(request)
            })
            .collect::<Vec<_>>();
        let requests_len = requests.len();
        let pushed = self.worker.load_requests.push_iter(requests.into_iter());
        assert_eq!(pushed, requests_len);
    }

    fn center(&mut self, ui: &mut Ui) {
        let Some((_, texture)) = self.loaded_texture else {
            return;
        };
        let mut scene = self.scene;
        let mut pan_delta = Vec2::ZERO;
        egui::Scene::new()
            .scroll_zooms(true)
            .show(ui, &mut scene, |ui| {
                let response = ui.image(texture).interact(Sense::DRAG);
                drawer_update(self, &response, ui);
                pan_delta = pan(&response);
            });
        self.scene = scene.translate(pan_delta);
    }
}

const NUM_KEYS: [Key; 9] = [
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
    Key::Num7,
    Key::Num8,
    Key::Num9,
];

fn pan(response: &Response) -> Vec2 {
    if response.dragged_by(PointerButton::Middle) {
        -response.drag_delta()
    } else {
        Vec2::ZERO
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

fn drawer_update(state: &mut State, response: &Response, ui: &Ui) {
    if let Some(pos) = response.hover_pos() {
        state.last_pos = pos;
    }
    draw(ui, response, state);
    drag(ui, response, state);
    display_objects(ui, state);
}

fn drag(ui: &Ui, response: &Response, state: &mut State) {
    start_drag(ui, response, state);
    update_drag(response, state);
    end_drag(response, &mut state.drag);
}

fn draw(ui: &Ui, response: &Response, state: &mut State) {
    start_draw(response, &mut state.draw_start);
    update_draw(ui, response, state.draw_start);
    end_draw(response, state);
}

fn end_drag(response: &Response, drag: &mut Option<Drag>) {
    if response.drag_stopped_by(PointerButton::Primary) {
        *drag = None;
    }
}

fn update_drag(response: &Response, state: &mut State) {
    if response.dragged_by(PointerButton::Primary)
        && let Some(drag) = &mut state.drag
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
        state.objects[drag.index].bounding =
            Rect::from_two_pos(Pos2::new(x1, y1), Pos2::new(x2, y2));
    }
}

fn start_drag(ui: &Ui, response: &Response, state: &mut State) {
    let Some(pos) = response.hover_pos() else {
        return;
    };
    if let Some((index, bounding)) = state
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
            state.drag = Some(Drag {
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

fn end_draw(response: &Response, state: &mut State) {
    if response.drag_stopped_by(PointerButton::Secondary) {
        let bounding = Rect::from_two_pos(
            state.draw_start,
            response.hover_pos().unwrap_or(state.last_pos),
        );
        if state.requested_texture.is_some() {
            return;
        }
        let Some((_, texture)) = state.loaded_texture else {
            return;
        };
        let size = texture.size;
        let bounding = bounding.intersect(Rect::from_min_size(Pos2::ZERO, size));
        if bounding.area() < 50.0 {
            return;
        }
        let object = Object {
            bounding,
            class: state.selected_class,
        };
        state.objects.push(object);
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

fn start_draw(response: &Response, pos: &mut Pos2) {
    if response.drag_started_by(PointerButton::Secondary) {
        *pos = response.hover_pos().unwrap();
    }
}

fn display_objects(ui: &Ui, state: &State) {
    let objects = &state.objects;
    let painter = ui.painter();
    let color = Color32::from_rgb(255, 10, 10);
    for Object { bounding, class } in objects.iter().copied() {
        painter.rect_stroke(bounding, 0.0, Stroke::new(1.0, color), StrokeKind::Middle);
        let class = &state.classes[class];
        painter.text(
            bounding.left_top(),
            Align2::new(Align::Min, Align::Min),
            class,
            TextStyle::Heading.resolve(&ui.global_style()),
            color,
        );
    }
}

fn contains(rect: Rect, pos: Pos2) -> bool {
    const TOLERANCE: f32 = 4.0;
    pos.x >= rect.left() - TOLERANCE
        && pos.x <= rect.right() + TOLERANCE
        && pos.y >= rect.top() - TOLERANCE
        && pos.y <= rect.bottom() + TOLERANCE
}

#[derive(Clone, Copy)]
enum Strip {
    Low,
    Middle,
    High,
}

impl Strip {
    fn from_rect_pos(low: f32, high: f32, pos: f32) -> Self {
        const TOLERANCE: f32 = 4.0;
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

struct Worker {
    load_requests: Prod<LoadRequest>,
    load_responses: Cons<(LoadRequest, SizedTexture)>,
    free_requests: Prod<TextureId>,
}

impl Worker {
    #[allow(clippy::cast_precision_loss)]
    fn start(
        files: Vec<String>,
        texture_manager: Arc<RwLock<TextureManager>>,
        context: Context,
    ) -> Self {
        let (load_request_prod, mut load_request_cons) = HeapRb::<LoadRequest>::new(64).split();
        let (mut load_response_prod, load_response_cons) =
            HeapRb::<(LoadRequest, SizedTexture)>::new(2).split();
        let (free_request_prod, mut free_request_cons) = HeapRb::<TextureId>::new(16).split();

        thread::spawn(move || {
            loop {
                for id in free_request_cons.pop_iter() {
                    texture_manager.write().free(id);
                }
                for request in load_request_cons.pop_iter() {
                    if request.is_cancelled() {
                        continue;
                    }
                    let file = &files[request.index];
                    let image = image::open(file).unwrap();
                    if request.is_cancelled() {
                        continue;
                    }
                    let image = match request.size {
                        ImageSize::Full => image,
                        ImageSize::Thumbnail => image.resize_to_fill(180, 180, FilterType::Nearest),
                    };
                    let width = image.width();
                    let height = image.height();
                    let size = [image.width() as usize, image.height() as usize];
                    let image_buffer = image.to_rgba8();
                    let pixels = image_buffer.as_flat_samples();
                    let image = ColorImage::from_rgba_unmultiplied(size, pixels.as_slice());
                    let image = ImageData::Color(Arc::new(image));
                    let options = egui::TextureOptions {
                        magnification: TextureFilter::Nearest,
                        minification: TextureFilter::Nearest,
                        wrap_mode: TextureWrapMode::ClampToEdge,
                        mipmap_mode: None,
                    };
                    let id = texture_manager
                        .write()
                        .alloc(file.to_owned(), image, options);
                    let texture = SizedTexture {
                        id,
                        size: Vec2::new(width as f32, height as f32),
                    };
                    load_response_prod.try_push((request, texture)).unwrap();

                    // if there is no animation or interaction on gui,
                    // redraw will not be triggered,
                    // no images will be fetched and old image will be shown in the center,
                    // so triggering redraw after loading texture manually
                    context.request_repaint();
                }
            }
        });

        Self {
            load_requests: load_request_prod,
            load_responses: load_response_cons,
            free_requests: free_request_prod,
        }
    }
}

#[derive(Debug)]
struct LoadRequest {
    index: usize,
    size: ImageSize,
    cancelled: Arc<AtomicBool>,
}

impl LoadRequest {
    fn new(index: usize, size: ImageSize) -> Self {
        Self {
            index,
            size,
            cancelled: Arc::default(),
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
enum ImageSize {
    Full,
    Thumbnail,
}

type Prod<T> = Caching<Arc<SharedRb<Heap<T>>>, true, false>;
type Cons<T> = Caching<Arc<SharedRb<Heap<T>>>, false, true>;

enum RequestedTexture {
    Requested(Arc<AtomicBool>),
    Loaded(SizedTexture),
}

impl RequestedTexture {
    fn cancel_or<F>(self, f: F)
    where
        F: FnOnce(SizedTexture),
    {
        match self {
            RequestedTexture::Requested(cancelled) => cancelled.store(true, Ordering::Release),
            RequestedTexture::Loaded(texture) => f(texture),
        }
    }
}
