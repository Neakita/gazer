use crate::annotation::{
    State,
    worker::{ImageSize, LoadRequest, RequestedTexture},
};
use egui::{Panel, ScrollArea, Spinner, Ui, Vec2};
use ringbuf::traits::Producer;
use rustc_hash::FxHashMap;
use std::{
    collections::hash_map::Entry,
    ops::Range,
    sync::{Arc, atomic::Ordering},
};

pub(super) struct Gallery {
    pub(super) resolved_range: Range<usize>,
    pub(super) textures: FxHashMap<usize, RequestedTexture>,
    pub(super) images_len: usize,
    pub(super) selected_image_index: Option<usize>,
}

impl Gallery {
    pub(super) fn new(images_len: usize) -> Self {
        Self {
            resolved_range: Range::default(),
            textures: FxHashMap::default(),
            images_len,
            selected_image_index: Option::default(),
        }
    }
}

impl State {
    pub(super) fn layout_gallery(&mut self, ui: &mut Ui) {
        Panel::left("images").resizable(false).show(ui, |ui| {
            ScrollArea::vertical().show_rows(ui, 200.0, self.gallery.images_len, |ui, range| {
                self.set_thumbnails_range(range.clone());
                let size = Vec2::new(ui.available_width(), 200.0);
                for index in range {
                    match self.gallery.textures[&index] {
                        RequestedTexture::Requested(_) => {
                            ui.add_sized(size, Spinner::new());
                        }
                        RequestedTexture::Loaded(texture) => {
                            let image = egui::Image::new(texture);
                            let button = egui::Button::new(image)
                                .selected(Some(index) == self.gallery.selected_image_index);
                            let response = ui.add_sized(size, button);
                            if response.clicked() {
                                let request = LoadRequest::new(index, ImageSize::Full);
                                if let Some(cancelled) = &self.view.requested_texture {
                                    cancelled.store(true, Ordering::Release);
                                }
                                self.view.requested_texture = Some(Arc::clone(&request.cancelled));
                                self.worker.load_requests.try_push(request).unwrap();
                            }
                        }
                    }
                }
            });
        });
    }

    fn set_thumbnails_range(&mut self, range: Range<usize>) {
        if self.gallery.resolved_range == range {
            return;
        }
        self.remove_textures_outside(&range);
        self.gallery.resolved_range.clone_from(&range);
        self.request_load(range);
    }

    fn remove_textures_outside(&mut self, range: &Range<usize>) {
        let resolved = &self.gallery.resolved_range;
        let before = resolved.start.min(range.start)..range.start;
        let after = range.end.min(resolved.end)..resolved.end;
        for texture in before
            .chain(after)
            .filter_map(|index| self.gallery.textures.remove(&index))
        {
            texture.cancel_or(|texture| self.worker.free_requests.try_push(texture.id).unwrap());
        }
    }

    fn request_load(&mut self, range: Range<usize>) {
        let requests = range
            .filter_map(|index| {
                let Entry::Vacant(entry) = self.gallery.textures.entry(index) else {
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
}
