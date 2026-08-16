#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const EXT: &str = "json";

/// The alias the "say" key is bound to.
const SAY_ALIAS: &str = "quote";
/// The alias the "switch quotes" key is bound to.
const NEXT_ALIAS: &str = "switchquotes";

const USAGE: &str = "\
usage: bind [--input <file.json>] [--output <file.cfg>]

  --input   load editor state from a JSON file
  --output  write the generated console script here and exit
            without opening the window

With no arguments, opens the window on a fresh state.";

#[derive(Default, PartialEq, Debug)]
struct Args {
    input: Option<PathBuf>,
    output: Option<PathBuf>,
}

/// Split out from `main` so it can be exercised without a real argv.
fn parse_args<I: Iterator<Item = String>>(args: I) -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut args = args;

    while let Some(arg) = args.next() {
        // Accept both `--input path` and `--input=path`.
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag.to_owned(), Some(value.to_owned())),
            None => (arg.clone(), None),
        };

        let slot = match flag.as_str() {
            "--input" => &mut parsed.input,
            "--output" => &mut parsed.output,
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unknown argument: {other}\n\n{USAGE}")),
        };

        let value = match inline {
            Some(value) => value,
            None => args
                .next()
                .ok_or_else(|| format!("{flag} needs a path\n\n{USAGE}"))?,
        };

        if value.is_empty() {
            return Err(format!("{flag} needs a path\n\n{USAGE}"));
        }
        *slot = Some(PathBuf::from(value));
    }

    Ok(parsed)
}

fn load_state(path: &Path) -> Result<State, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut state: State =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    state.clamp();
    state.shuffle_randomized();
    Ok(state)
}

fn save_state(path: &Path, state: &State) -> Result<(), String> {
    let json = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| format!("{}: {e}", path.display()))
}

fn main() -> std::process::ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return std::process::ExitCode::from(2);
        }
    };

    let state = match &args.input {
        Some(path) => match load_state(path) {
            Ok(state) => state,
            Err(e) => {
                eprintln!("bind: {e}");
                return std::process::ExitCode::FAILURE;
            }
        },
        None => State::default(),
    };

    // `--output` means batch: do the work on the terminal and never open a window.
    if let Some(output) = &args.output {
        return match std::fs::write(output, state.script()) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("bind: {}: {e}", output.display());
                std::process::ExitCode::FAILURE
            }
        };
    }

    match run_gui(state, args.input) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bind: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run_gui(state: State, path: Option<PathBuf>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([900.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "bind",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, state, path)))),
    )
}

/// One tab: a named list of quotes.
#[derive(Serialize, Deserialize, Clone, Default)]
struct QuoteList {
    /// Doubles as the alias prefix in the generated script, so it must not
    /// contain spaces, and is forced lowercase. `sanitize_name` enforces both
    /// as you type.
    name: String,
    quotes: Vec<String>,
    /// Shuffle the quotes when enabled. Kept out of `script()` so the order
    /// can't churn on every repaint - it happens at the two points where a new
    /// order is wanted: when the box is ticked, and on load.
    /// `serde(default)` keeps files written before this field loadable.
    #[serde(default)]
    randomize: bool,
    /// Wrapped around every quote in this list when it's said. Not trimmed, so
    /// a trailing space in the prefix survives as a separator.
    #[serde(default)]
    say_prefix: String,
    #[serde(default)]
    say_postfix: String,
}

impl QuoteList {
    /// Quotes with the blanks dropped and the affixes applied, in the order
    /// they'll be numbered in the script.
    fn usable_quotes(&self) -> Vec<String> {
        let pre = say_safe(&self.say_prefix);
        let post = say_safe(&self.say_postfix);

        self.quotes
            .iter()
            .map(|q| q.trim())
            .filter(|q| !q.is_empty())
            .map(|q| format!("{pre}{}{post}", say_safe(q)))
            .collect()
    }

    /// Prefix for every alias this list generates, so two lists pasted into the
    /// same config don't overwrite each other's aliases.
    fn alias_prefix(&self) -> String {
        let cleaned: String = self
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();

        let cleaned = cleaned.trim_matches('_').to_ascii_lowercase();
        if cleaned.is_empty() {
            "quotes".to_owned()
        } else {
            cleaned
        }
    }
}

/// Split pasted text into one quote per line, dropping blanks and surrounding
/// whitespace.
fn split_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The console has no escape for a double quote inside a quoted string, so
/// anything heading into a `say` has to give them up.
fn say_safe(text: &str) -> String {
    text.replace('"', "'")
}

/// Keep a list name usable as a console alias: lowercase, and with spaces and
/// quotes dropped outright rather than substituted.
fn sanitize_name(name: &mut String) {
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '"')
        // char::to_lowercase yields an iterator, since some chars widen.
        .flat_map(char::to_lowercase)
        .collect();

    if cleaned != *name {
        *name = cleaned;
    }
}

/// The part of the app that gets written to disk.
#[derive(Serialize, Deserialize, Clone)]
struct State {
    say_key: String,
    switch_key: String,
    lists: Vec<QuoteList>,
    active: usize,
}

impl Default for State {
    fn default() -> Self {
        Self {
            say_key: "=".to_owned(),
            switch_key: "-".to_owned(),
            lists: vec![QuoteList {
                name: "default".to_owned(),
                quotes: vec!["Nice shot!".to_owned(), "Good game".to_owned()],
                ..Default::default()
            }],
            active: 0,
        }
    }
}

impl State {
    /// A loaded file can name any index, so keep `active` pointing at a real list.
    fn clamp(&mut self) {
        if self.lists.is_empty() {
            self.lists.push(QuoteList {
                name: "default".to_owned(),
                quotes: Vec::new(),
                ..Default::default()
            });
        }
        self.active = self.active.min(self.lists.len() - 1);
    }

    /// Reshuffle every list that opted in. Called on load, so a randomized list
    /// comes up in a fresh order each time rather than the order it was saved in.
    fn shuffle_randomized(&mut self) {
        let mut rng = rand::rng();
        for list in self.lists.iter_mut().filter(|l| l.randomize) {
            list.quotes.shuffle(&mut rng);
        }
    }

    /// Build the console script covering every quote list.
    ///
    /// Per list, quotes are numbered from zero as `<name>N`. Each one says its
    /// line and then advances `<name>` to the next index, so the say key walks
    /// the list on its own.
    ///
    /// The list name is the dispatcher, so `quote` -> `<name>` -> the current
    /// `<name>N`. Aliases resolve when called, so the chain always lands on
    /// wherever the dispatcher was last pointed.
    ///
    /// `switchquotesN` is a second chain over the lists themselves: it repoints
    /// `quote` at another list and advances itself, so the switch key moves
    /// between lists rather than within one.
    fn script(&self) -> String {
        let mut out = String::from("// generated by bind\n");
        let mut emitted_any = false;

        for list in &self.lists {
            let quotes = list.usable_quotes();
            let p = list.alias_prefix();

            out += &format!("\n// {}\n", list.name);
            if quotes.is_empty() {
                out += "// (no quotes)\n";
                continue;
            }
            emitted_any = true;

            // Saying a quote also advances the dispatcher to the next one, so
            // the last quote wraps back to index 0 rather than running off.
            for (i, quote) in quotes.iter().enumerate() {
                let next = (i + 1) % quotes.len();
                out += &format!("alias \"{p}{i}\" \"say {quote}; alias {p} {p}{next}\"\n");
            }

            // Every list starts pointed at its own first quote.
            out += &format!("alias \"{p}\" \"{p}0\"\n");
        }

        if !emitted_any {
            return "// No quotes yet.".to_owned();
        }

        // The list switcher. Only lists with quotes get an entry: an empty one
        // has no dispatcher alias, so pointing `quote` at it would go nowhere.
        let switchable: Vec<&QuoteList> = self
            .lists
            .iter()
            .filter(|l| !l.usable_quotes().is_empty())
            .collect();

        out += "\n// switch lists\n";
        for (i, list) in switchable.iter().enumerate() {
            let next = (i + 1) % switchable.len();
            // The echo names the list this entry selects, not the one after it.
            out += &format!(
                "alias \"{NEXT_ALIAS}{i}\" \"alias {SAY_ALIAS} {p}; \
                 alias {NEXT_ALIAS} {NEXT_ALIAS}{next}; \
                 echo switching to {p};\"\n",
                p = list.alias_prefix(),
            );
        }
        out.push('\n');

        // Always start on the first list, regardless of which tab is on screen.
        // `switchable` is never empty here - the `emitted_any` check returned
        // early otherwise.
        let p = switchable[0].alias_prefix();

        out += &format!("alias \"{SAY_ALIAS}\" \"{p}\"\n");
        // `quote` already starts on list 0, so aim the chain at list 1 - else
        // the first press re-selects the list you are on and looks like a no-op.
        // With a single list this wraps back to 0, which is the only option.
        let first_switch = 1 % switchable.len();
        out += &format!("alias \"{NEXT_ALIAS}\" \"{NEXT_ALIAS}{first_switch}\"\n");

        // A blank key means "don't bind it" - the aliases above are still
        // defined, so the key can be bound by hand later.
        let say_key = self.say_key.trim();
        let switch_key = self.switch_key.trim();

        if !say_key.is_empty() || !switch_key.is_empty() {
            out.push('\n');
        }
        if !say_key.is_empty() {
            out += &format!("bind \"{say_key}\" \"{SAY_ALIAS}\"\n");
        }
        if !switch_key.is_empty() {
            out += &format!("bind \"{switch_key}\" \"{NEXT_ALIAS}\"\n");
        }
        out
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Save,
    Load,
}

impl Mode {
    fn title(self) -> &'static str {
        match self {
            Self::Save => "Save",
            Self::Load => "Load",
        }
    }
}

/// In-app file browser. We can't use a native dialog here: `rfd` needs either
/// GTK3 dev libraries or a running xdg-desktop-portal, and neither is present.
struct Picker {
    mode: Mode,
    dir: PathBuf,
    filename: String,
}

impl Picker {
    fn new(mode: Mode, current: Option<&Path>) -> Self {
        let dir = current
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();

        let filename = current
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("quotes.{EXT}"));

        Self {
            mode,
            dir,
            filename,
        }
    }

    /// Subdirectories and matching files in the current directory, dirs first.
    fn entries(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let Ok(read) = std::fs::read_dir(&self.dir) else {
            return (Vec::new(), Vec::new());
        };

        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        for entry in read.flatten() {
            let path = entry.path();
            let hidden = path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'));
            if hidden {
                continue;
            }

            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == EXT) {
                files.push(path);
            }
        }

        dirs.sort();
        files.sort();
        (dirs, files)
    }
}

struct App {
    state: State,
    /// Where the state was last saved to or loaded from.
    path: Option<PathBuf>,
    status: String,
    picker: Option<Picker>,
    about_open: bool,
    /// Buffer for the bulk-add dialog; `Some` while it's open.
    bulk: Option<String>,
    /// Set by BIND_SCREENSHOT=<path>: render a few frames, save a PNG, quit.
    screenshot: Option<PathBuf>,
    frame_count: u32,
}

impl App {
    fn new(_cc: &eframe::CreationContext<'_>, state: State, path: Option<PathBuf>) -> Self {
        let status = match &path {
            Some(path) => format!("Loaded {}", path.display()),
            None => "Ready".to_owned(),
        };

        Self {
            state,
            path,
            status,
            picker: None,
            about_open: false,
            bulk: None,
            screenshot: std::env::var_os("BIND_SCREENSHOT").map(PathBuf::from),
            frame_count: 0,
        }
    }

    /// Debug aid: grab the window to a PNG so the render can be inspected
    /// without a human at the screen.
    fn handle_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else {
            return;
        };

        self.frame_count += 1;
        ctx.request_repaint();

        // Give the layout a couple of frames to settle before capturing.
        if self.frame_count == 3 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }

        let shot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });

        if let Some(image) = shot {
            let saved = image::save_buffer(
                &path,
                image.as_raw(),
                image.width() as u32,
                image.height() as u32,
                image::ColorType::Rgba8,
            );
            match saved {
                Ok(()) => eprintln!("wrote {}", path.display()),
                Err(e) => eprintln!("screenshot failed: {e}"),
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn save_to(&mut self, path: PathBuf) {
        self.status = match save_state(&path, &self.state) {
            Ok(()) => {
                let msg = format!("Saved to {}", path.display());
                self.path = Some(path);
                msg
            }
            Err(e) => format!("Save failed: {e}"),
        };
    }

    fn load_from(&mut self, path: PathBuf) {
        self.status = match load_state(&path) {
            Ok(state) => {
                self.state = state;
                let msg = format!("Loaded {}", path.display());
                self.path = Some(path);
                msg
            }
            Err(e) => format!("Load failed: {e}"),
        };
    }

    fn menu_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Save").clicked() {
                        self.picker = Some(Picker::new(Mode::Save, self.path.as_deref()));
                        ui.close();
                    }
                    if ui.button("Load").clicked() {
                        self.picker = Some(Picker::new(Mode::Load, self.path.as_deref()));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Exit").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });

                ui.menu_button("Help", |ui| {
                    if ui.button("About").clicked() {
                        self.about_open = true;
                        ui.close();
                    }
                });
            });
        });
    }

    /// Left section: the two key fields, plus a tab per quote list.
    fn controls(&mut self, ctx: &egui::Context) {
        // A distinctly lighter fill so the two halves read as separate sections;
        // the default panel background is identical on both sides.
        let frame = egui::Frame::side_top_panel(&ctx.style())
            .fill(ctx.style().visuals.widgets.noninteractive.bg_fill)
            .inner_margin(egui::Margin::same(8));

        egui::SidePanel::left("controls")
            .resizable(true)
            .default_width(320.0)
            .width_range(240.0..=560.0)
            .frame(frame)
            .show(ctx, |ui| {
                ui.heading("Bindings");
                ui.add_space(6.0);

                egui::Grid::new("keys")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Key to say:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.state.say_key)
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();

                        ui.label("Key to switch quotes:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.state.switch_key)
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();
                    });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(2.0);

                ui.label(egui::RichText::new("Quote lists").strong());
                self.tab_row(ui);
                ui.separator();
                self.tab_contents(ui);
            });
    }

    fn tab_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            for i in 0..self.state.lists.len() {
                let name = self.state.lists[i].name.clone();
                let label = if name.trim().is_empty() {
                    format!("List {}", i + 1)
                } else {
                    name
                };
                ui.selectable_value(&mut self.state.active, i, label);
            }

            if ui.button("+").on_hover_text("New quote list").clicked() {
                self.state.lists.push(QuoteList {
                    name: format!("list{}", self.state.lists.len() + 1),
                    quotes: Vec::new(),
                    ..Default::default()
                });
                self.state.active = self.state.lists.len() - 1;
            }
        });
    }

    fn tab_contents(&mut self, ui: &mut egui::Ui) {
        let active = self.state.active;
        let only_list = self.state.lists.len() == 1;
        let mut delete_list = false;
        let mut shuffled = false;

        ui.horizontal(|ui| {
            ui.label("Name:");
            let name = &mut self.state.lists[active].name;
            let response = ui.add(
                egui::TextEdit::singleline(name)
                    .hint_text("lowercase, no spaces")
                    .desired_width(f32::INFINITY),
            );
            if response.changed() {
                sanitize_name(name);
            }
        });
        ui.label(
            egui::RichText::new(format!("Alias prefix: {}", self.state.lists[active].alias_prefix()))
                .weak()
                .small(),
        );

        ui.add_space(4.0);

        egui::Grid::new("affixes")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                let list = &mut self.state.lists[active];

                ui.label("Prefix:");
                ui.add(
                    egui::TextEdit::singleline(&mut list.say_prefix)
                        .hint_text("before every quote")
                        .desired_width(f32::INFINITY),
                );
                ui.end_row();

                ui.label("Postfix:");
                ui.add(
                    egui::TextEdit::singleline(&mut list.say_postfix)
                        .hint_text("after every quote")
                        .desired_width(f32::INFINITY),
                );
                ui.end_row();
            });

        ui.add_space(4.0);

        ui.horizontal(|ui| {
            if ui.button("Add quote").clicked() {
                self.state.lists[active].quotes.push(String::new());
            }
            if ui
                .button("Add many")
                .on_hover_text("Paste several quotes, one per line")
                .clicked()
            {
                self.bulk = Some(String::new());
            }

            // Shuffle on the transition to checked, not inside script() --
            // script() runs every repaint, so ordering there would never settle.
            let list = &mut self.state.lists[active];
            let toggled = ui
                .checkbox(&mut list.randomize, "Randomize")
                .on_hover_text("Shuffle this list's order")
                .changed();

            if toggled && list.randomize {
                list.quotes.shuffle(&mut rand::rng());
                shuffled = true;
            }

            if ui
                .add_enabled(!only_list, egui::Button::new("Delete list"))
                .clicked()
            {
                delete_list = true;
            }
        });

        ui.add_space(4.0);

        let mut remove_quote = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let quotes = &mut self.state.lists[active].quotes;
                if quotes.is_empty() {
                    ui.weak("No quotes yet.");
                }

                for (i, quote) in quotes.iter_mut().enumerate() {
                    // Rows shift when one is removed, so key the ids by index.
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            if ui.button("×").on_hover_text("Remove quote").clicked() {
                                remove_quote = Some(i);
                            }
                            ui.add(
                                egui::TextEdit::singleline(quote)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                    });
                }
            });

        if let Some(i) = remove_quote {
            self.state.lists[active].quotes.remove(i);
        }
        if delete_list {
            self.state.lists.remove(active);
            self.state.clamp();
        }
        if shuffled {
            self.status = format!("Randomized \"{}\"", self.state.lists[active].name);
        }
    }

    /// Right section: the generated script, read-only, with a Copy button.
    fn output(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            let script = self.state.script();

            ui.horizontal(|ui| {
                ui.heading("Output");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Copy").clicked() {
                        ctx.copy_text(script.clone());
                        self.status = "Copied script to clipboard".to_owned();
                    }
                });
            });

            ui.separator();

            // Each console command has to sit on its own line, so scroll
            // sideways rather than soft-wrapping long alias definitions.
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            // glyph_width needs write access: it may rasterize the glyph.
            let char_width = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
            let longest = script.lines().map(str::len).max().unwrap_or(0);
            let text_width =
                (longest as f32 * char_width + 16.0).max(ui.available_width());
            let height = ui.available_height();

            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // A `&str` buffer is what makes the TextEdit read-only while
                    // still allowing selection and scrolling.
                    ui.add_sized(
                        [text_width, height],
                        egui::TextEdit::multiline(&mut script.as_str())
                            .code_editor()
                            .desired_width(text_width),
                    );
                });
        });
    }

    fn picker_modal(&mut self, ctx: &egui::Context) {
        let Some(picker) = &mut self.picker else {
            return;
        };

        let mode = picker.mode;
        let mut chosen: Option<PathBuf> = None;
        let mut cancelled = false;

        let modal = egui::Modal::new(egui::Id::new("file_picker")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(mode.title());

            ui.horizontal(|ui| {
                if ui.button("..").on_hover_text("Parent directory").clicked() {
                    if let Some(parent) = picker.dir.parent() {
                        picker.dir = parent.to_path_buf();
                    }
                }
                ui.label(picker.dir.display().to_string());
            });

            ui.separator();

            let (dirs, files) = picker.entries();
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for dir in dirs {
                        let label = format!("{}/", file_name(&dir));
                        if ui.selectable_label(false, label).clicked() {
                            picker.dir = dir;
                        }
                    }
                    for file in files {
                        let name = file_name(&file);
                        let selected = name == picker.filename;
                        if ui
                            .selectable_label(selected, name.clone())
                            .clicked()
                        {
                            picker.filename = name;
                        }
                    }
                });

            ui.separator();

            ui.horizontal(|ui| {
                ui.label("File:");
                ui.add(
                    egui::TextEdit::singleline(&mut picker.filename)
                        .desired_width(f32::INFINITY),
                );
            });

            ui.horizontal(|ui| {
                let target = picker.dir.join(&picker.filename);
                // Loading a file that isn't there would just error out, so block it here.
                let enabled = !picker.filename.trim().is_empty()
                    && (mode == Mode::Save || target.is_file());

                if ui
                    .add_enabled(enabled, egui::Button::new(mode.title()))
                    .clicked()
                {
                    chosen = Some(target);
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        });

        if let Some(path) = chosen {
            match mode {
                Mode::Save => self.save_to(path),
                Mode::Load => self.load_from(path),
            }
            self.picker = None;
        } else if cancelled || modal.should_close() {
            self.picker = None;
        }
    }

    /// Bulk entry: one quote per line, appended to the active list.
    fn bulk_modal(&mut self, ctx: &egui::Context) {
        let Some(buffer) = self.bulk.as_mut() else {
            return;
        };

        let mut confirm = false;
        let mut cancel = false;

        let modal = egui::Modal::new(egui::Id::new("bulk_add")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Add quotes");
            ui.label(
                egui::RichText::new("One quote per line. Blank lines are skipped.")
                    .weak()
                    .small(),
            );
            ui.add_space(6.0);

            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(buffer)
                            .desired_width(f32::INFINITY)
                            .desired_rows(12),
                    );
                });

            ui.add_space(6.0);
            let count = split_lines(buffer).len();
            ui.horizontal(|ui| {
                let label = match count {
                    1 => "Add 1 quote".to_owned(),
                    n => format!("Add {n} quotes"),
                };
                if ui.add_enabled(count > 0, egui::Button::new(label)).clicked() {
                    confirm = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });

        if confirm {
            let added = split_lines(buffer);
            let count = added.len();
            self.bulk = None;

            let active = self.state.active;
            self.state.lists[active].quotes.extend(added);
            self.status = match count {
                1 => "Added 1 quote".to_owned(),
                n => format!("Added {n} quotes"),
            };
        } else if cancel || modal.should_close() {
            self.bulk = None;
        }
    }

    fn about_modal(&mut self, ctx: &egui::Context) {
        if !self.about_open {
            return;
        }

        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("about")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.heading("bind");
            ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
            ui.label("Built with egui 0.33");
            ui.separator();
            if ui.button("Close").clicked() {
                close = true;
            }
        });

        if close || modal.should_close() {
            self.about_open = false;
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Panel order matters: these two span the full width, so they go first.
        self.menu_bar(ctx);
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.label(&self.status);
        });

        self.controls(ctx);
        self.output(ctx);

        self.picker_modal(ctx);
        self.bulk_modal(ctx);
        self.about_modal(ctx);

        self.handle_screenshot(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_cycles_back_to_first_quote() {
        let state = State {
            say_key: "f".into(),
            switch_key: "g".into(),
            lists: vec![QuoteList {
                name: "My Taunts".into(),
                quotes: vec!["one".into(), "say \"two\"".into(), "  ".into()],
                ..Default::default()
            }],
            active: 0,
        };
        let s = state.script();
        println!("{s}");
        assert!(s.contains("alias \"my_taunts\" \"my_taunts0\""));
        assert!(s.contains("alias \"quote\" \"my_taunts\"\n"));
        // The dispatcher has to be repointed by the selectors, or `quote`
        // resolves to an alias that was never defined.
        assert!(s.contains("alias my_taunts my_taunts0"));
    }

    #[test]
    fn name_field_drops_spaces_and_quotes_and_lowercases() {
        let mut name = String::from("My \"Cool\" List");
        sanitize_name(&mut name);
        assert_eq!(name, "mycoollist");

        // Already-clean names are left exactly as they are.
        let mut clean = String::from("taunts_2");
        sanitize_name(&mut clean);
        assert_eq!(clean, "taunts_2");
    }

    #[test]
    fn prefix_falls_back_when_name_is_unusable() {
        let list = QuoteList { name: "***".into(), quotes: Vec::new(), ..Default::default() };
        assert_eq!(list.alias_prefix(), "quotes");
    }

    #[test]
    fn every_list_gets_a_dispatcher_entry() {
        let state = State {
            say_key: "=".into(),
            switch_key: "-".into(),
            lists: vec![
                QuoteList { name: "First".into(), quotes: vec!["a".into()], ..Default::default() },
                QuoteList { name: "Second".into(), quotes: vec!["b".into()], ..Default::default() },
                QuoteList { name: "Empty".into(), quotes: Vec::new(), ..Default::default() },
            ],
            active: 0,
        };
        let s = state.script();
        println!("{s}");
        assert!(s.contains("alias \"first\" \"first0\""));
        assert!(s.contains("alias \"second\" \"second0\""));
        // A list with no quotes has no `empty0` to point at.
        assert!(!s.contains("alias \"empty\" \"empty0\""));
    }

    #[test]
    fn quote_defaults_to_first_list_not_the_active_tab() {
        let state = State {
            say_key: "=".into(),
            switch_key: "-".into(),
            lists: vec![
                QuoteList { name: "Empty".into(), quotes: Vec::new(), ..Default::default() },
                QuoteList { name: "First".into(), quotes: vec!["a".into()], ..Default::default() },
                QuoteList { name: "Second".into(), quotes: vec!["b".into()], ..Default::default() },
            ],
            // The second switchable list is on screen, but `quote` must still
            // start on the first one.
            active: 2,
        };
        let s = state.script();
        assert!(s.contains(r#"alias "quote" "first""#));
        assert!(!s.contains(r#"alias "quote" "second""#));
    }

    #[test]
    fn blank_keys_emit_no_bind_line() {
        let mut state = State::default();

        state.say_key = "  ".into();
        let s = state.script();
        assert!(!s.lines().any(|l| l.starts_with("bind") && l.ends_with("\"quote\"")));
        // The switch key is still set, so its bind survives.
        assert!(s.contains("bind \"-\" \"switchquotes\""));
        // The aliases are unaffected either way.
        assert!(s.contains("alias \"quote\" \"default\""));

        state.switch_key = String::new();
        let s = state.script();
        assert!(!s.contains("bind "), "no binds expected, got:\n{s}");
        assert!(
            s.ends_with("alias \"switchquotes\" \"switchquotes0\"\n"),
            "trailing blank line:\n{s:?}"
        );
    }

    #[test]
    fn affixes_wrap_every_quote() {
        let state = State {
            say_key: "u".into(),
            switch_key: "i".into(),
            lists: vec![QuoteList {
                name: "Taunts".into(),
                quotes: vec!["one".into(), "two".into()],
                say_prefix: "[TF2] ".into(),
                say_postfix: " o7".into(),
                ..Default::default()
            }],
            active: 0,
        };
        let s = state.script();
        println!("{s}");
        assert!(s.contains(r#"alias "taunts0" "say [TF2] one o7; alias taunts taunts1""#));
        // The last quote wraps the dispatcher back to index 0.
        assert!(s.contains(r#"alias "taunts1" "say [TF2] two o7; alias taunts taunts0""#));
    }

    #[test]
    fn affix_quotes_are_stripped_too() {
        let list = QuoteList {
            name: "T".into(),
            quotes: vec!["hi".into()],
            say_prefix: "he said \"".into(),
            say_postfix: "\"".into(),
            ..Default::default()
        };
        assert_eq!(list.usable_quotes(), vec!["he said 'hi'"]);
    }

    #[test]
    fn switcher_chain_wraps_and_skips_empty_lists() {
        let state = State {
            say_key: "u".into(),
            switch_key: "i".into(),
            lists: vec![
                QuoteList { name: "Alpha".into(), quotes: vec!["a".into()], ..Default::default() },
                QuoteList { name: "Empty".into(), quotes: Vec::new(), ..Default::default() },
                QuoteList { name: "Beta".into(), quotes: vec!["b".into()], ..Default::default() },
            ],
            active: 0,
        };
        let s = state.script();
        println!("{s}");
        assert!(s.contains(
            r#"alias "switchquotes0" "alias quote alpha; alias switchquotes switchquotes1; echo switching to alpha;""#
        ));
        // Two switchable lists, so index 1 wraps back to 0.
        assert!(s.contains(
            r#"alias "switchquotes1" "alias quote beta; alias switchquotes switchquotes0; echo switching to beta;""#
        ));
        // The empty list never appears in the chain.
        assert!(!s.contains("switchquotes2"));
        assert!(!s.contains("quote empty"));
        // Two switchable lists, so the chain starts aimed at the second one:
        // `quote` is already on the first, so starting at 0 would not move.
        assert!(s.contains(r#"alias "switchquotes" "switchquotes1""#));
    }

    #[test]
    fn state_round_trips_through_a_json_file() {
        let state = State {
            say_key: "u".into(),
            switch_key: "i".into(),
            lists: vec![
                QuoteList {
                    name: "Taunts".into(),
                    quotes: vec!["one".into(), "two".into()],
                    randomize: true,
                    say_prefix: "[x] ".into(),
                    say_postfix: " o7".into(),
                },
                QuoteList { name: "Other".into(), quotes: vec!["b".into()], ..Default::default() },
            ],
            active: 1,
        };

        let path = std::env::temp_dir().join("bind_roundtrip.json");
        std::fs::write(&path, serde_json::to_string_pretty(&state).unwrap()).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        let mut back: State = serde_json::from_str(&text).unwrap();
        back.clamp();
        std::fs::remove_file(&path).ok();

        // State has no PartialEq, but identical scripts means every field that
        // matters survived the trip.
        assert_eq!(back.script(), state.script());
        assert_eq!(back.active, 1);
        assert!(back.lists[0].randomize);
        assert_eq!(back.lists[0].say_prefix, "[x] ");
    }

    #[test]
    fn json_written_before_the_newer_fields_still_loads() {
        let old = r#"{
            "say_key": "f",
            "switch_key": "g",
            "lists": [{ "name": "Old", "quotes": ["hi"] }],
            "active": 0
        }"#;

        let state: State = serde_json::from_str(old).expect("old files must still load");
        assert_eq!(state.lists[0].name, "Old");
        assert!(!state.lists[0].randomize);
        assert_eq!(state.lists[0].say_prefix, "");
    }

    #[test]
    fn load_of_a_bogus_index_is_clamped_not_a_panic() {
        let json = r#"{
            "say_key": "f", "switch_key": "g",
            "lists": [{ "name": "One", "quotes": ["hi"] }],
            "active": 99
        }"#;

        let mut state: State = serde_json::from_str(json).unwrap();
        state.clamp();
        assert_eq!(state.active, 0);
        let _ = state.script();
    }

    fn args(list: &[&str]) -> Result<Args, String> {
        parse_args(list.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn parses_both_argument_spellings() {
        assert_eq!(
            args(&["--input", "a.json", "--output", "b.cfg"]).unwrap(),
            Args { input: Some("a.json".into()), output: Some("b.cfg".into()) }
        );
        assert_eq!(
            args(&["--input=a.json", "--output=b.cfg"]).unwrap(),
            Args { input: Some("a.json".into()), output: Some("b.cfg".into()) }
        );
        assert_eq!(args(&[]).unwrap(), Args { input: None, output: None });
        assert_eq!(
            args(&["--input", "only.json"]).unwrap(),
            Args { input: Some("only.json".into()), output: None }
        );
    }

    #[test]
    fn rejects_bad_arguments() {
        // A flag with no path would otherwise silently become None.
        assert!(args(&["--input"]).is_err());
        assert!(args(&["--output"]).is_err());
        assert!(args(&["--input="]).is_err());
        assert!(args(&["--nope", "x"]).is_err());
        assert!(args(&["extra.json"]).is_err());
        assert!(args(&["--help"]).is_err());
    }

    #[test]
    fn a_path_that_looks_like_a_flag_is_still_taken_as_the_value() {
        assert_eq!(
            args(&["--input", "--output"]).unwrap(),
            Args { input: Some("--output".into()), output: None }
        );
    }

    #[test]
    fn bulk_split_drops_blanks_and_trims() {
        let text = "  first \n\n second\n\t\nthird   \n";
        assert_eq!(split_lines(text), vec!["first", "second", "third"]);
        assert!(split_lines("").is_empty());
        assert!(split_lines("   \n\n  ").is_empty());
        // A line with no trailing newline still counts.
        assert_eq!(split_lines("only"), vec!["only"]);
    }

    #[test]
    fn a_single_list_aims_the_switcher_at_itself() {
        // 1 % 1 == 0: with nowhere else to go the chain must not reference a
        // switchquotes1 that was never defined.
        let s = State::default().script();
        assert!(s.contains(r#"alias "switchquotes" "switchquotes0""#));
        assert!(!s.contains("switchquotes1"));
    }

    #[test]
    fn every_switch_entry_echoes_the_list_it_selects() {
        let state = State {
            say_key: "=".into(),
            switch_key: "-".into(),
            lists: vec![
                QuoteList { name: "one".into(), quotes: vec!["a".into()], ..Default::default() },
                QuoteList { name: "two".into(), quotes: vec!["b".into()], ..Default::default() },
                QuoteList { name: "three".into(), quotes: vec!["c".into()], ..Default::default() },
            ],
            active: 0,
        };
        let s = state.script();

        for name in ["one", "two", "three"] {
            let line = s
                .lines()
                .find(|l| l.contains(&format!("alias quote {name};")))
                .unwrap_or_else(|| panic!("no switch entry selects {name}:\n{s}"));
            assert!(
                line.contains(&format!("echo switching to {name};")),
                "entry selecting {name} echoes something else: {line}"
            );
        }
    }

    #[test]
    fn randomized_lists_reshuffle_on_load_and_others_do_not() {
        let ordered: Vec<String> = (0..20).map(|i| format!("q{i}")).collect();
        let state = State {
            say_key: "=".into(),
            switch_key: "-".into(),
            lists: vec![
                QuoteList {
                    name: "shuffled".into(),
                    quotes: ordered.clone(),
                    randomize: true,
                    ..Default::default()
                },
                QuoteList {
                    name: "fixed".into(),
                    quotes: ordered.clone(),
                    randomize: false,
                    ..Default::default()
                },
            ],
            active: 0,
        };

        let path = std::env::temp_dir().join("bind_shuffle_on_load.json");
        save_state(&path, &state).unwrap();

        // 20! orderings, so a run of identical loads means it is not shuffling.
        let mut saw_a_new_order = false;
        for _ in 0..10 {
            let loaded = load_state(&path).unwrap();

            let mut got = loaded.lists[0].quotes.clone();
            assert_ne!(got, Vec::<String>::new());
            got.sort();
            let mut want = ordered.clone();
            want.sort();
            assert_eq!(got, want, "shuffling must not add or drop quotes");

            // The opted-out list keeps the exact order it was saved in.
            assert_eq!(loaded.lists[1].quotes, ordered);

            if loaded.lists[0].quotes != ordered {
                saw_a_new_order = true;
            }
        }
        std::fs::remove_file(&path).ok();

        assert!(saw_a_new_order, "randomize: true list never reordered on load");
    }

    #[test]
    fn empty_list_is_not_a_panic() {
        let mut state = State::default();
        state.lists[0].quotes.clear();
        assert!(state.script().starts_with("//"));
    }

    #[test]
    fn clamp_fixes_out_of_range_active() {
        let mut state = State {
            say_key: "f".into(),
            switch_key: "g".into(),
            lists: Vec::new(),
            active: 7,
        };
        state.clamp();
        assert_eq!(state.active, 0);
        assert_eq!(state.lists.len(), 1);
    }
}
