mod drawer;

use crate::annotation::drawer::State as Drawer;
use eframe::{Frame, NativeOptions};
use egui::{
    CentralPanel, Context, ImageData, Panel, PointerButton, Rect, Response, ScrollArea, Sense,
    Spinner, TextureFilter, TextureOptions, TextureWrapMode, Ui, Vec2, ViewportBuilder,
    epaint::TextureManager, load::SizedTexture, mutex::RwLock,
};
use image::imageops::FilterType;
use ringbuf::{
    SharedRb,
    storage::Heap,
    traits::{Consumer, Producer, Split},
    wrap::caching::Caching,
};
use std::{
    collections::{HashMap, hash_map::Entry},
    fs,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use tracing::instrument;

pub(super) fn run_gui() {
    let options = NativeOptions {
        viewport: ViewportBuilder::default().with_inner_size([320.0, 240.0]),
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
    images: Images,
    scene: Rect,
    drawer: Drawer,
}

impl State {
    fn new(context: &Context) -> Self {
        Self {
            images: Images::new(images_names(), context.tex_manager()),
            scene: Rect::ZERO,
            drawer: Drawer::default(),
        }
    }
}

struct Images {
    files: Vec<String>,
    thumbnails: Resolver,
    selected: Option<Selected>,
}

impl Images {
    fn fetch(&mut self) {
        for (index, image_kind, cancelled, texture) in self.thumbnails.responses.pop_iter() {
            if cancelled.load(Ordering::Acquire) {
                self.thumbnails.texture_manager.write().free(texture.id);
                continue;
            }
            match image_kind {
                ImageKind::Thumbnail => {
                    self.thumbnails
                        .textures
                        .insert(index, RequestedTexture::Loaded(texture))
                        .unwrap();
                }
                ImageKind::Full => {
                    let Some(selected) = &mut self.selected else {
                        self.thumbnails.texture_manager.write().free(texture.id);
                        continue;
                    };
                    selected.texture = RequestedTexture::Loaded(texture);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ImageKind {
    Thumbnail,
    Full,
}

struct Resolver {
    range: Range<usize>,
    textures: HashMap<usize, RequestedTexture>,
    requests: Caching<Arc<SharedRb<Heap<(usize, ImageKind, Arc<AtomicBool>)>>>, true, false>,
    responses: Caching<
        Arc<SharedRb<Heap<(usize, ImageKind, Arc<AtomicBool>, SizedTexture)>>>,
        false,
        true,
    >,
    texture_manager: Arc<RwLock<TextureManager>>,
}

enum RequestedTexture {
    Requested(Arc<AtomicBool>),
    Loaded(SizedTexture),
}

impl Resolver {
    fn start(files: Vec<String>, texture_manager: Arc<RwLock<TextureManager>>) -> Self {
        let (request_prod, mut request_cons) =
            ringbuf::HeapRb::<(usize, ImageKind, Arc<AtomicBool>)>::new(32).split();
        let (mut response_prod, response_cons) =
            ringbuf::HeapRb::<(usize, ImageKind, Arc<AtomicBool>, SizedTexture)>::new(8).split();
        {
            let texture_manager = Arc::clone(&texture_manager);
            thread::spawn(move || {
                loop {
                    let Some((index, image_kind, mut cancelled)) = request_cons.try_pop() else {
                        thread::sleep(Duration::from_millis(1));
                        continue;
                    };
                    if cancelled.load(Ordering::Acquire) {
                        continue;
                    }
                    let mut texture =
                        load_image(&mut texture_manager.write(), &files[index], image_kind);
                    while let Err(response) =
                        response_prod.try_push((index, image_kind, cancelled, texture))
                    {
                        cancelled = response.2;
                        texture = response.3;
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            });
        }
        Self {
            range: Range::default(),
            textures: HashMap::default(),
            requests: request_prod,
            responses: response_cons,
            texture_manager,
        }
    }

    fn get(&self, index: usize) -> Option<SizedTexture> {
        match self.textures[&index] {
            RequestedTexture::Requested(_) => None,
            RequestedTexture::Loaded(texture) => Some(texture),
        }
    }

    fn set_range(&mut self, range: &Range<usize>) {
        if self.range == *range {
            return;
        }
        for texture in self.take_textures_to_forget(range).collect::<Vec<_>>() {
            match texture {
                RequestedTexture::Requested(cancelled) => cancelled.store(true, Ordering::Release),
                RequestedTexture::Loaded(texture) => self.texture_manager.write().free(texture.id),
            }
        }
        for index in range.clone() {
            let Entry::Vacant(vacant_entry) = self.textures.entry(index) else {
                continue;
            };
            let cancelled = Arc::new(AtomicBool::default());
            self.requests
                .try_push((index, ImageKind::Thumbnail, cancelled.clone()))
                .unwrap();
            vacant_entry.insert(RequestedTexture::Requested(cancelled));
        }
        self.range.clone_from(range);
    }

    fn take_textures_to_forget(
        &mut self,
        range: &Range<usize>,
    ) -> impl Iterator<Item = RequestedTexture> {
        let resolved = &self.range;
        let before = resolved.start.min(range.start)..range.start;
        let after = range.end.min(resolved.end)..resolved.end;
        let indexes = before.chain(after);
        indexes.filter_map(|index| self.textures.remove(&index))
    }

    fn indexes_to_forget(&self, range: &Range<usize>) -> impl Iterator<Item = usize> {
        let (before, after) = self.ranges_to_forget(range);
        before.chain(after)
    }

    fn ranges_to_forget(&self, range: &Range<usize>) -> (Range<usize>, Range<usize>) {
        let resolved = &self.range;
        let before = resolved.start.min(range.start)..range.start;
        let after = range.end.min(resolved.end)..resolved.end;
        (before, after)
    }
}

struct Selected {
    index: usize,
    texture: RequestedTexture,
}

impl Images {
    fn new(files: Vec<String>, texture_manager: Arc<RwLock<TextureManager>>) -> Self {
        Self {
            files: files.clone(),
            thumbnails: Resolver::start(files, texture_manager),
            selected: None,
        }
    }

    fn len(&self) -> usize {
        self.files.len()
    }
}

#[allow(clippy::cast_precision_loss)]
fn load_image(texture_manager: &mut TextureManager, file: &str, kind: ImageKind) -> SizedTexture {
    let image = image::open(file).unwrap();
    let image = match kind {
        ImageKind::Thumbnail => image.resize_to_fill(50, 50, FilterType::Nearest),
        ImageKind::Full => image,
    };
    let width = image.width();
    let height = image.height();
    let buffer = image.to_rgba8();
    let pixels = buffer.as_flat_samples();
    let image =
        egui::ColorImage::from_rgba_unmultiplied([width as _, height as _], pixels.as_slice());
    let image = ImageData::Color(Arc::new(image));
    let id = texture_manager.alloc(
        file.to_owned(),
        image,
        TextureOptions {
            magnification: TextureFilter::Nearest,
            minification: TextureFilter::Nearest,
            wrap_mode: TextureWrapMode::ClampToEdge,
            mipmap_mode: None,
        },
    );
    SizedTexture {
        id,
        size: Vec2::new(width as f32, height as f32),
    }
}

fn images_names() -> Vec<String> {
    let directory = std::env::current_dir().unwrap();
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

impl eframe::App for State {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut Frame) {
        images(ui, &mut self.images);
        center(self, ui);
    }
}

fn images(ui: &mut Ui, images: &mut Images) {
    Panel::left("Images panel").show(ui, |ui| {
        const ROW_HEIGHT: f32 = 200.0;
        ScrollArea::vertical().max_width(300.0).show_rows(
            ui,
            ROW_HEIGHT,
            images.len(),
            |ui, range| {
                images.thumbnails.set_range(&range);
                images.fetch();
                for index in range.clone() {
                    let Some(texture) = images.thumbnails.get(index) else {
                        ui.add_sized([ui.available_width(), ROW_HEIGHT], Spinner::new());
                        continue;
                    };
                    let image =
                        egui::Image::new(texture).fit_to_exact_size(Vec2::new(200.0, 200.0));
                    let button = egui::Button::new(image)
                        .selected(images.selected.as_ref().is_some_and(|x| index == x.index));
                    if ui.add_sized([ROW_HEIGHT, ROW_HEIGHT], button).clicked() {
                        let cancelled = Arc::new(AtomicBool::default());
                        images
                            .thumbnails
                            .requests
                            .try_push((index, ImageKind::Full, cancelled.clone()))
                            .unwrap();
                        images.selected = Some(Selected {
                            index,
                            texture: RequestedTexture::Requested(cancelled),
                        });
                    }
                }
            },
        )
    });
}

fn center(state: &mut State, ui: &mut Ui) {
    let Some(Selected { texture, .. }) = state.images.selected.as_ref() else {
        return;
    };
    let texture = match texture {
        RequestedTexture::Requested(_) => return,
        RequestedTexture::Loaded(texture) => texture,
    };
    CentralPanel::no_frame().show(ui, |ui| {
        let mut pan_delta = Vec2::ZERO;
        egui::Scene::new()
            .scroll_zooms(true)
            .zoom_range(1.0..=f32::INFINITY)
            .show(ui, &mut state.scene, |ui| {
                let response = ui.image(*texture).interact(Sense::DRAG);
                drawer::update(&mut state.drawer, &response, ui);
                pan(&response, &mut pan_delta);
            });
        state.scene = state.scene.translate(pan_delta);
    });
}

fn pan(response: &Response, delta: &mut Vec2) {
    if response.dragged_by(PointerButton::Middle) {
        *delta = -response.drag_delta();
    }
}
