use crate::annotation::State;
use egui::{PointerButton, Rect, Response, Sense, TextureId, Ui, Vec2, load::SizedTexture};
use std::sync::{Arc, atomic::AtomicBool};

pub(super) struct View {
    pub(super) requested_texture: Option<Arc<AtomicBool>>,
    pub(super) loaded_texture: Option<(usize, SizedTexture)>,
    pub(super) scene: Rect,
}

impl Default for View {
    fn default() -> Self {
        Self {
            requested_texture: Option::default(),
            loaded_texture: Option::default(),
            scene: Rect::ZERO,
        }
    }
}

impl View {
    pub(super) fn set_loaded(&mut self, index: usize, texture: SizedTexture) -> Option<TextureId> {
        self.requested_texture = None;
        if let Some((_, texture)) = self.loaded_texture.replace((index, texture)) {
            return Some(texture.id);
        }
        None
    }
}

impl State {
    pub(super) fn drawer_layout(&mut self, ui: &mut Ui) {
        let Some((_, texture)) = self.view.loaded_texture else {
            return;
        };
        let mut scene = self.view.scene;
        let mut pan_delta = Vec2::ZERO;
        egui::Scene::new()
            .scroll_zooms(true)
            .show(ui, &mut scene, |ui| {
                let response = ui.image(texture).interact(Sense::DRAG);
                self.drawer_update(&response, ui);
                pan_delta = pan(&response);
            });
        self.view.scene = scene.translate(pan_delta);
    }
}

fn pan(response: &Response) -> Vec2 {
    if response.dragged_by(PointerButton::Middle) {
        -response.drag_delta()
    } else {
        Vec2::ZERO
    }
}
