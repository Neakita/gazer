use egui::{Key, Panel, TextEdit, Ui};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader},
    mem,
};

#[derive(Default)]
pub(super) struct Tooling {
    new_class: String,
    pub(super) classes: Vec<String>,
    pub(super) selected_class: usize,
}

const FILE: &str = "classes.txt";

impl Tooling {
    pub(super) fn from_file() -> io::Result<Self> {
        let file = File::open(FILE)?;
        let reader = BufReader::new(file);
        let classes = reader.lines().collect::<io::Result<_>>()?;
        Ok(Self {
            classes,
            ..Default::default()
        })
    }

    pub(super) fn layout(&mut self, ui: &mut Ui) {
        Panel::right("tooling").resizable(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                let class_name = TextEdit::singleline(&mut self.new_class)
                    .desired_width(80.0)
                    .hint_text("New class");
                let enter_pressed = ui.add(class_name).lost_focus()
                    && ui.input(|input| input.key_pressed(Key::Enter));
                if (enter_pressed || ui.button("+").clicked()) && !self.new_class.is_empty() {
                    self.classes.push(mem::take(&mut self.new_class));
                    self.save_classes().unwrap();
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
    }

    fn save_classes(&self) -> io::Result<()> {
        fs::write(FILE, self.classes.join("\n"))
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
