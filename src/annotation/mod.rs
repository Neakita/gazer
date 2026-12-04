mod drawing;
mod gallery;
mod tooling;
mod view;
mod worker;

use crate::annotation::{
    drawing::Drawer, gallery::Gallery, tooling::Tooling, view::View, worker::Worker,
};
use eframe::{Frame, NativeOptions};
use egui::{Context, Ui, ViewportBuilder};
use std::{ffi::OsStr, fs, path::Path, sync::Arc};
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
    gallery: Gallery,
    view: View,
    worker: Worker,
    drawer: Drawer,
    tooling: Tooling,
    files: Arc<[String]>,
}

impl eframe::App for State {
    #[instrument(skip_all)]
    fn ui(&mut self, ui: &mut Ui, _frame: &mut Frame) {
        self.fetch_loaded_images();
        self.gallery_layout(ui);
        self.tooling.layout(ui);
        self.drawer_layout(ui);
    }
}

impl State {
    fn new(context: &Context) -> Self {
        let extension: &OsStr = OsStr::new("png");
        let files: Arc<[String]> = fs::read_dir(std::env::current_dir().unwrap())
            .unwrap()
            .flatten()
            .filter(|entry| Path::new(&entry.file_name()).extension() == Some(extension))
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect::<Arc<[String]>>();
        Self {
            gallery: Gallery::default(),
            view: View::default(),
            worker: Worker::start(files.clone(), context.tex_manager(), context.clone()),
            drawer: Drawer::default(),
            tooling: Tooling::from_file().unwrap_or_default(),
            files,
        }
    }
}
