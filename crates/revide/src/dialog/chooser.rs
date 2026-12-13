//! The chooser is the root viewport until a workspace or file is chosen.
//! It deliberately has no editor runtime or working-directory side effects.
use super::{
    labels::{caption, Labels},
    strong, Palette,
};
use crate::{
    launcher::{self, Picker, Recents, Target},
    settings::Settings,
};
use eframe::egui::*;
use std::{path::PathBuf, sync::mpsc};

struct Recent {
    path: PathBuf,
    name: String,
    detail: String,
    branch: Option<String>,
    available: bool,
}

impl Recent {
    fn new(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let detail = launcher::display(&path);
        let available = path.is_dir();
        let branch = if available {
            red::editor::rendering::git_branch_from_head(&path)
        } else {
            None
        };
        Self {
            path,
            name,
            detail,
            branch,
            available,
        }
    }

    fn matches(&self, needle: &str) -> bool {
        self.detail.to_lowercase().contains(needle)
            || self
                .branch
                .as_ref()
                .is_some_and(|s| s.to_lowercase().contains(needle))
    }
}

#[derive(Default)]
struct Navigation {
    changed: bool,
    delta: isize,
    enter: bool,
}

pub struct Chooser {
    icon: TextureHandle,
    base: Option<PathBuf>,
    fallback: bool,
    query: String,
    focus: bool,
    selected: usize,
    recents: Vec<Recent>,
    loading: Option<mpsc::Receiver<anyhow::Result<Vec<Recent>>>>,
    picker: Picker,
    error: Option<String>,
    history_error: Option<String>,
}

impl Chooser {
    pub fn new(ctx: &Context, settings: &Settings) -> Self {
        let mut chooser = Self {
            icon: super::icon(ctx),
            base: None,
            fallback: false,
            query: String::new(),
            focus: true,
            selected: 0,
            recents: Vec::new(),
            loading: None,
            picker: Picker::default(),
            error: None,
            history_error: None,
        };
        chooser.reload(ctx, settings);
        chooser
    }
    pub fn reload(&mut self, ctx: &Context, settings: &Settings) {
        let configured = launcher::start_dir(&settings.default_directory);
        self.fallback = configured.is_none();
        self.base = configured.or_else(|| launcher::start_dir("~"));
        self.history_error = None;
        self.error = None;
        self.selected = 0;
        self.loading = None;
        self.recents.clear();
        if !settings.remember_workspaces {
            return;
        }
        // Unmounted volumes and Git metadata must not hold up the first frame.
        let (tx, rx) = mpsc::channel();
        self.loading = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let entries = Recents::load().map(|r| r.folders.into_iter().map(Recent::new).collect());
            let _ = tx.send(entries);
            ctx.request_repaint_of(ViewportId::ROOT);
        });
    }
    pub fn warn(&mut self, message: String) {
        self.error = Some(message);
    }
    pub fn focus_search(&mut self) {
        self.focus = true;
    }

    pub fn browse(&mut self, ctx: &Context, folder: bool) {
        self.picker.start(ctx, self.base.clone(), folder);
    }
    #[cfg(target_os = "macos")]
    pub fn documents(&mut self, paths: Vec<String>) -> Option<Target> {
        self.select(paths.into_iter().map(PathBuf::from).collect())
    }
    fn select(&mut self, files: Vec<PathBuf>) -> Option<Target> {
        match Target::open(files) {
            Ok(target) => Some(target),
            Err(e) => {
                self.error = Some(e.to_string());
                self.focus = true;
                None
            }
        }
    }

    fn receive_history(&mut self) {
        let Some(rx) = &self.loading else { return };
        match rx.try_recv() {
            Ok(Ok(entries)) => {
                self.recents = entries;
                self.select_first();
            }
            Ok(Err(err)) => self.history_error = Some(format!("Cannot read recent folders. {err}")),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.history_error = Some("Could not load recent folders.".into())
            }
            Err(mpsc::TryRecvError::Empty) => return,
        }
        self.loading = None;
    }

    fn select_first(&mut self) {
        let needle = self.query.trim().to_lowercase();
        let matches = self.recents.iter().filter(|r| r.matches(&needle));
        self.selected = matches
            .enumerate()
            .filter(|(_, r)| r.available)
            .min_by_key(|(_, r)| r.name.to_lowercase() != needle)
            .map_or(0, |(index, _)| index);
    }

    fn shortcuts(&mut self, ctx: &Context) -> Option<Vec<PathBuf>> {
        let was_picking = self.picker.active();
        if let Some(path) = self.picker.take() {
            return Some(vec![path]);
        }
        if was_picking {
            self.focus = true;
            return None;
        }
        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect::<Vec<_>>()
        });
        if !dropped.is_empty() {
            return Some(dropped);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::O)) {
            self.browse(ctx, true);
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::O)) {
            self.browse(ctx, false);
        }
        None
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        settings: &Settings,
        open_settings: &mut bool,
        blocked: bool,
    ) -> Option<Target> {
        self.receive_history();
        if !blocked && !Popup::is_any_open(ctx) {
            if let Some(files) = self.shortcuts(ctx) {
                return self.select(files);
            }
        }
        let p = Palette::new(ctx.input(|i| i.raw.system_theme == Some(Theme::Dark)));
        let card = CentralPanel::default()
            .frame(Frame::NONE.fill(p.page))
            .show(ctx, |ui| {
                p.apply(ui);
                if blocked || self.picker.active() {
                    ui.disable();
                }
                let screen = ui.max_rect();
                let size = (screen.size() - vec2(32., 34.)).min(vec2(568., 512.));
                let bounds = Rect::from_center_size(screen.center(), size);
                let mut panel = ui.new_child(
                    UiBuilder::new()
                        .max_rect(bounds)
                        .layout(Layout::top_down(Align::Min)),
                );
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(&mut panel, |ui| {
                        ui.set_width(ui.available_width());
                        self.header(ui, p, open_settings);
                        let keys = self.search(ui, p);
                        let height = (size.y - 239.).clamp(106., 265.);
                        let path = self.list(ui, p, keys, settings.remember_workspaces, height);
                        self.buttons(ui, p);
                        path
                    })
                    .inner
            });
        card.inner.and_then(|path| self.select(vec![path]))
    }

    fn header(&self, ui: &mut Ui, p: Palette, open_settings: &mut bool) {
        let (_, header) = ui.allocate_space(vec2(ui.available_width(), 52.));
        let mark = Rect::from_min_size(header.min, Vec2::splat(52.));
        ui.painter().image(
            self.icon.id(),
            mark,
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
        ui.painter().label_text(
            header.min + vec2(65., 14.),
            Align2::LEFT_CENTER,
            "Revide",
            strong(ui, 23.),
            p.title,
        );
        ui.painter().label_text(
            header.min + vec2(65., 40.),
            Align2::LEFT_CENTER,
            "Open a workspace",
            FontId::proportional(14.),
            p.sub,
        );
        let button = Rect::from_min_size(header.right_top() + vec2(-83., 13.), vec2(82., 26.));
        if ui.place(button, Button::new("Settings…")).clicked() {
            *open_settings = true;
        }
        ui.add_space(16.);
    }

    fn search(&mut self, ui: &mut Ui, p: Palette) -> Navigation {
        let active = ui.is_enabled() && !Popup::is_any_open(ui.ctx());
        let mut keys = Navigation::default();
        if active {
            keys.delta = ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    1
                } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    -1
                } else {
                    0
                }
            });
        }
        let hint = "Search recent workspaces or enter a path";
        let search = ui.add(
            TextEdit::singleline(&mut self.query)
                .hint_text(hint)
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(12, 10))
                .font(FontId::proportional(14.)),
        );
        ui.ctx()
            .accesskit_node_builder(search.id, |n| n.set_label(hint));
        if active && (self.focus || keys.delta != 0) {
            search.request_focus();
            self.focus = false;
        }
        keys.enter = active
            && (search.lost_focus() || search.has_focus())
            && ui.input(|i| i.key_pressed(Key::Enter));
        if keys.enter {
            self.focus = true;
        }
        let reset = active && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if reset {
            self.query.clear();
            self.focus = true;
        }
        keys.changed = reset || search.changed();
        if keys.changed {
            self.select_first();
            self.error = None;
        }
        ui.add_space(7.);
        let base = self
            .base
            .as_deref()
            .map(launcher::display)
            .unwrap_or_else(|| "Unavailable".into());
        caption(
            ui,
            format!("Starting folder    {base}"),
            FontId::proportional(12.),
            p.sub,
        );
        if let Some(err) = self.error.as_ref().or(self.history_error.as_ref()) {
            ui.add_space(5.);
            caption(ui, err, FontId::proportional(12.), p.accent);
        } else if self.fallback {
            ui.add_space(5.);
            caption(
                ui,
                "Starting folder unavailable. Change it in Settings → General.",
                FontId::proportional(12.),
                p.accent,
            );
        }
        ui.add_space(11.);
        keys
    }

    fn history_header(&mut self, ui: &mut Ui, p: Palette) -> bool {
        let (row, heading) =
            ui.allocate_exact_size(vec2(ui.available_width(), 28.), Sense::hover());
        ui.add_space(5.);
        let title = "Recent workspaces";
        heading.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), title));
        ui.painter().label_text(
            row.left_center(),
            Align2::LEFT_CENTER,
            title,
            strong(ui, 13.),
            p.ink,
        );
        if self.recents.is_empty() && self.history_error.is_none() {
            return false;
        }

        // Match the heading's baseline and keep the full row height clickable.
        let label = "Clear Recents…";
        let hit = Align2::RIGHT_CENTER.align_size_within_rect(vec2(108., row.height()), row);
        let action = ui
            .interact(hit, ui.id().with("clear-recents"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        action.widget_info(|| WidgetInfo::labeled(WidgetType::Button, action.enabled(), label));
        let was_open = Popup::is_any_open(ui.ctx());
        if action.hovered() || action.has_focus() || was_open {
            ui.painter()
                .rect_filled(hit, 8, p.accent.gamma_multiply(0.09));
        }
        ui.painter().label_text(
            hit.right_center() - vec2(7., 0.),
            Align2::RIGHT_CENTER,
            label,
            FontId::proportional(13.),
            p.accent,
        );
        let accepted = super::controls::confirm_action(
            ui,
            p,
            &action,
            "Clear recent workspaces?",
            "Your files and saved sessions stay intact.",
            "Clear List",
        );
        if was_open && !Popup::is_any_open(ui.ctx()) {
            self.focus = true;
        }
        accepted
    }

    fn list(
        &mut self,
        ui: &mut Ui,
        p: Palette,
        keys: Navigation,
        remember: bool,
        height: f32,
    ) -> Option<PathBuf> {
        let clear_all = self.history_header(ui, p);
        let typed = self.query.trim();
        let needle = typed.to_lowercase();
        let explicit =
            typed.starts_with(['~', '.', '/']) || std::path::Path::new(typed).is_absolute();
        let matches = self
            .recents
            .iter()
            .filter(|r| r.matches(&needle))
            .collect::<Vec<_>>();
        self.selected = self
            .selected
            .saturating_add_signed(keys.delta)
            .min(matches.len().saturating_sub(1));
        let mut path = None;
        let mut remove = None;
        if keys.enter {
            if !typed.is_empty() && (matches.is_empty() || explicit) {
                match launcher::resolve(typed, self.base.as_deref()) {
                    Ok(value) => path = Some(value),
                    Err(e) => self.error = Some(e.to_string()),
                }
            } else if let Some(r) = matches.get(self.selected) {
                path = Some(r.path.clone());
            } else if self.loading.is_none() {
                self.picker.start(ui.ctx(), self.base.clone(), true);
            }
        }

        let frame = Frame::NONE.fill(p.rail).corner_radius(14).inner_margin(6);
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            if matches.is_empty() {
                let message = if self.loading.is_some() {
                    "Loading workspaces…"
                } else if self.error.is_some() {
                    "Edit the path or choose a folder below."
                } else if !needle.is_empty() {
                    "Press Return to open this path."
                } else if !remember {
                    "Recents are off. Enable them in Settings → General."
                } else {
                    "Open a folder to get started, or drop a file here."
                };
                let layout = Layout::centered_and_justified(Direction::TopDown);
                ui.allocate_ui_with_layout(vec2(ui.available_width(), height), layout, |ui| {
                    caption(ui, message, FontId::proportional(13.), p.sub);
                });
                return;
            }
            let scroll = ScrollArea::vertical()
                .id_salt("recent-list")
                .max_height(height)
                .auto_shrink([false, false]);
            scroll.show(ui, |ui| {
                ui.set_min_height(height);
                for (i, entry) in matches.iter().enumerate() {
                    let selected = self.selected == i;
                    let (r, forget) = recent_row(ui, p, entry, selected);
                    if selected && (keys.delta != 0 || keys.changed) {
                        r.scroll_to_me(None);
                    }
                    if r.clicked() {
                        path = Some(entry.path.clone());
                    }
                    if forget {
                        remove = Some(entry.path.clone());
                    }
                }
            });
        });
        if clear_all || remove.is_some() {
            let result = match &remove {
                Some(folder) => Recents::remove(folder),
                None => Recents::clear(),
            };
            match result {
                Ok(()) => {
                    self.recents
                        .retain(|e| !clear_all && remove.as_ref() != Some(&e.path));
                    self.select_first();
                    self.error = None;
                    self.history_error = None;
                    self.focus = true;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        path
    }

    fn buttons(&mut self, ui: &mut Ui, p: Palette) {
        ui.add_space(16.);
        ui.horizontal(|ui| {
            if ui
                .add_sized([110., 32.], Button::new("Open File…"))
                .clicked()
            {
                self.browse(ui.ctx(), false);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let fg = if p.dark { p.page } else { Color32::WHITE };
                let folder = Button::new(RichText::new("Open Folder…").color(fg)).fill(p.accent);
                if ui.add_sized([132., 32.], folder).clicked() {
                    self.browse(ui.ctx(), true);
                }
            });
        });
    }
}

fn recent_row(ui: &mut Ui, p: Palette, entry: &Recent, selected: bool) -> (Response, bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 53.), Sense::hover());
    let remove = Rect::from_center_size(rect.right_center() - vec2(16., 0.), vec2(27., 28.));
    let row = Rect::from_min_max(rect.min, pos2(remove.left(), rect.bottom()));
    let response = ui.interact(row, ui.id().with(&entry.path), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, &entry.detail)
    });
    if selected || response.has_focus() || response.hovered() {
        ui.painter().rect_filled(
            rect,
            10,
            if selected {
                p.accent.gamma_multiply(if p.dark { 0.19 } else { 0.095 })
            } else {
                p.sel
            },
        );
    }
    let c = row.left_center() + vec2(22., 0.);
    let icon = if selected { p.accent } else { p.sub };
    ui.painter().rect_stroke(
        Rect::from_center_size(c + vec2(0., 1.), vec2(20., 13.)),
        3,
        (1.45, icon),
        StrokeKind::Middle,
    );
    ui.painter().line(
        vec![
            c + vec2(-9., -5.),
            c + vec2(-9., -8.),
            c + vec2(-2., -8.),
            c + vec2(1., -5.),
        ],
        (1.45, icon),
    );
    let label = if entry.available {
        entry.branch.as_deref().unwrap_or("")
    } else {
        "Unavailable"
    };
    let right = row.right() - 8.;
    let tags = if !label.is_empty() && row.width() > 340. {
        ui.painter()
            .layout_no_wrap(label.into(), FontId::proportional(12.), p.sub)
            .size()
            .x
            .min(row.width() * 0.4)
            + 14.
    } else {
        0.
    };
    if tags > 0. {
        let bounds = Rect::from_min_max(pos2(right - tags, row.top()), pos2(right, row.bottom()));
        ui.painter_at(bounds).label_text(
            bounds.right_center(),
            Align2::RIGHT_CENTER,
            label,
            FontId::proportional(12.),
            p.sub,
        );
    }
    let text = Rect::from_min_max(row.min + vec2(44., 0.), pos2(right - tags, row.bottom()));
    let pen = ui.painter_at(text);
    pen.label_text(
        text.left_center() - vec2(0., 9.),
        Align2::LEFT_CENTER,
        &entry.name,
        strong(ui, 14.),
        p.title,
    );
    pen.label_text(
        text.left_center() + vec2(0., 10.),
        Align2::LEFT_CENTER,
        &entry.detail,
        FontId::proportional(12.),
        p.sub,
    );
    let forget = ui
        .interact(
            remove,
            ui.id().with(("forget", &entry.path)),
            Sense::click(),
        )
        .on_hover_text("Remove from Recents");
    forget.widget_info(|| {
        WidgetInfo::labeled(WidgetType::Button, true, format!("Forget {}", entry.name))
    });
    if forget.hovered() || forget.has_focus() {
        ui.painter().circle_filled(remove.center(), 11., p.btn);
    }
    ui.painter().label_text(
        remove.center(),
        Align2::CENTER_CENTER,
        "×",
        FontId::proportional(15.),
        p.sub,
    );
    let tooltip = match &entry.branch {
        Some(branch) => format!("{}\n{branch}", entry.detail),
        None => entry.detail.clone(),
    };
    (response.on_hover_text(tooltip), forget.clicked())
}

#[test]
fn recent_search_preserves_the_full_worktree_branch_and_skips_missing_paths() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("red");
    let worktree = dir.path().join("red.checkout");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&worktree).unwrap();
    fs::create_dir(repo.join(".git")).unwrap();
    fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(worktree.join(".git"), "gitdir: ../metadata\n").unwrap();
    fs::create_dir(dir.path().join("metadata")).unwrap();
    fs::write(
        dir.path().join("metadata/HEAD"),
        "ref: refs/heads/fcoury/an-unusually-long-branch/launcher\n",
    )
    .unwrap();
    let mut chooser = Chooser::new(
        &Context::default(),
        &Settings {
            remember_workspaces: false,
            ..Default::default()
        },
    );
    chooser.recents = vec![
        Recent::new(dir.path().join("missing")),
        Recent::new(worktree),
        Recent::new(repo),
    ];
    chooser.select_first();
    assert_eq!(chooser.selected, 1);
    assert!(chooser.recents[1].matches("launcher"));
    chooser.query = "RED".into();
    chooser.select_first();
    let selected = chooser
        .recents
        .iter()
        .filter(|entry| entry.matches("red"))
        .nth(chooser.selected)
        .unwrap();
    assert_eq!(selected.name, "red", "exact folder names take priority");
}
