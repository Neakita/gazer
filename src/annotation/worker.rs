use egui::{
    ColorImage, Context, ImageData, TextureFilter, TextureId, TextureWrapMode, Vec2,
    epaint::TextureManager, load::SizedTexture, mutex::RwLock,
};
use image::imageops::FilterType;
use ringbuf::{
    HeapRb, SharedRb,
    storage::Heap,
    traits::{Consumer, Producer, Split},
    wrap::caching::Caching,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use crate::annotation::State;

pub(super) struct Worker {
    pub(super) load_requests: Prod<LoadRequest>,
    pub(super) load_responses: Cons<(LoadRequest, SizedTexture)>,
    pub(super) free_requests: Prod<TextureId>,
}

impl Worker {
    #[allow(clippy::cast_precision_loss)]
    pub(super) fn start(
        files: Arc<[String]>,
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
                thread::sleep(Duration::from_millis(50));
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
pub(super) struct LoadRequest {
    pub(super) index: usize,
    pub(super) size: ImageSize,
    pub(super) cancelled: Arc<AtomicBool>,
}

impl LoadRequest {
    pub(super) fn new(index: usize, size: ImageSize) -> Self {
        Self {
            index,
            size,
            cancelled: Arc::default(),
        }
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
pub(super) enum ImageSize {
    Full,
    Thumbnail,
}

type Prod<T> = Caching<Arc<SharedRb<Heap<T>>>, true, false>;
type Cons<T> = Caching<Arc<SharedRb<Heap<T>>>, false, true>;

pub(super) enum RequestedTexture {
    Requested(Arc<AtomicBool>),
    Loaded(SizedTexture),
}

impl RequestedTexture {
    pub(super) fn cancel_or<F>(self, f: F)
    where
        F: FnOnce(SizedTexture),
    {
        match self {
            RequestedTexture::Requested(cancelled) => cancelled.store(true, Ordering::Release),
            RequestedTexture::Loaded(texture) => f(texture),
        }
    }
}

impl State {
    pub(super) fn fetch_loaded_images(&mut self) {
        for (request, texture) in self.worker.load_responses.pop_iter() {
            if request.is_cancelled() {
                self.worker.free_requests.try_push(texture.id).unwrap();
                continue;
            }
            match request.size {
                ImageSize::Full => {
                    if let Some(id) = self.view.set_loaded(request.index, texture) {
                        self.worker.free_requests.try_push(id).unwrap();
                    }
                }
                ImageSize::Thumbnail => {
                    self.gallery
                        .textures
                        .insert(request.index, RequestedTexture::Loaded(texture));
                }
            }
        }
    }
}
