//! A file's changes, opened over the graph: the Hunk view with staging per hunk and per line,
//! the Inline and Split comparisons of the whole file, the File view and the editor that saves
//! the working-folder copy, and before / after pictures.

use super::widgets::Tip;
use super::App;
use super::ctxmenu::Later;
use super::icons::{self, Icon};
use super::repo::{DiffTarget, Loaded, RepoTab};
use super::theme::{ACCENT, GOOD, p};
use super::widgets::{self, Kind, REMOVED};
use egui::{Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use gitcraft_core::actions::Action;
use gitcraft_core::files::{FileVersions, PatchOp};
use gitcraft_core::git::{DiffLine, DiffLineKind, DiffSource, WORKDIR};

mod text_editor;

pub(super) use text_editor::{Comparison, Slot, comparison};
use text_editor::{HunkPick, Hunks, hunks};



/// A diff read for a tab.
#[derive(Default)]
pub struct DiffCache {
    /// Which read filled this entry: a read for an entry dropped since doesn't fill a new one.
    pub generation: u64,
    pub versions: Option<Loaded<FileVersions>>,
    pub lines: Option<Loaded<Vec<DiffLine>>>,
    images: Option<[Option<ImageSide>; 2]>,
}

impl DiffCache {
    fn limited_hunk(&self) -> bool {
        matches!(&self.lines, Some(Loaded::Ready(lines))
            if lines.first().is_some_and(|line| line.kind == DiffLineKind::Limit))
    }
}

/// What the open diff shows: the view, the edit in progress, picked lines.
#[derive(Default)]
pub struct DiffUi {
    pub(super) format_preview: Option<u64>,
    pub key: String,
    /// The file this view is of, which a save writes to.
    pub target: Option<DiffTarget>,
    pub file_view: bool,
    /// File View of a Markdown file shows it rendered (Preview) instead of its text (Code).
    pub md_preview: bool,
    pub editing: bool,
    pub draft: Option<String>,
    pub token: Option<String>,
    pub allow_large: bool,
    pub saving: bool,
    /// The JSON syntax error of the draft, at the edit it was checked at.
    pub(super) json_check: Option<(u64, Option<String>)>,
    /// The rustext editors of the File view and of the comparisons.
    pub(super) text: text_editor::TextViews,
    /// Counts edits in the editor, so a save or a comparison knows which text it was of.
    pub edits: u64,
    /// This view of the file (a run-wide id): a save or comparison from a view closed since
    /// changes nothing here.
    pub editor: u64,
}

pub fn source_label(src: &DiffSource) -> String {
    let short = |s: &str| s.chars().take(6).collect::<String>();
    match src {
        DiffSource::Unstaged => "Unstaged".into(),
        DiffSource::Staged => "Staged".into(),
        DiffSource::Commit(sha) => short(sha),
        DiffSource::Range(a, b) => format!("{} → {}", short(a), if b == WORKDIR { "Working folder".into() } else { short(b) }),
    }
}

pub(super) fn rename_paths(ui: &mut Ui, previous: &str, current: &str, later: &mut Vec<Later>) {
    let c = p();
    egui::Frame::new().fill(c.panel).inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 2.0;
        for (label, path, copy_tip) in [
            ("Previous path", previous, "Copy previous path"),
            ("Current path", current, "Copy current path"),
        ] {
            ui.horizontal(|ui| {
                ui.add_sized([85.0, 20.0], egui::Label::new(egui::RichText::new(label).size(11.5).color(c.fg3)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Copy, 13.0, copy_tip).clicked() {
                        let path = path.to_owned();
                        later.push(Box::new(move |app| app.copy(&path)));
                    }
                    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width().max(0.0), 20.0), Sense::hover());
                    let path_text = widgets::fit_path(ui, path, FontId::monospace(12.0), c.fg, rect.width());
                    ui.painter().galley(pos2(rect.left(), rect.center().y - path_text.size().y / 2.0), path_text, c.fg);
                    response.tip(path);
                });
            });
        }
    });
}

pub fn diff_key(t: &DiffTarget, allow_large: bool) -> String {
    format!("{:?}|{}|{}|{:?}|{}", t.source, t.file, t.untracked, t.parent, allow_large)
}

fn data_url_bytes(url: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let (_, data) = url.split_once(";base64,")?;
    base64::engine::general_purpose::STANDARD.decode(data).ok()
}

fn format_file_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    for (unit, size) in [("GiB", KIB * KIB * KIB), ("MiB", KIB * KIB), ("KiB", KIB)] {
        if bytes >= size {
            return format!("{:.1} {unit}", bytes as f64 / size as f64);
        }
    }
    format!("{bytes} {}", if bytes == 1 { "byte" } else { "bytes" })
}

fn lfs_file_details(ui: &mut Ui, tab: u64, target: &DiffTarget, file: &FileVersions, lfs: &gitcraft_core::files::LfsFilePreview, busy: bool, later: &mut Vec<Later>) {
    let c = p();
    let (status, ink) = match lfs.cached {
        Some(true) => ("Cached locally", GOOD),
        Some(false) => ("Download required", super::theme::WARN),
        None => ("Git LFS status unavailable", super::theme::WARN),
    };
    ui.add_space(8.0);
    egui::Frame::new().fill(c.panel).corner_radius(CornerRadius::same(5)).inner_margin(egui::Margin::same(11))
        .outer_margin(egui::Margin::symmetric(8, 0)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("Git LFS object").strong().size(13.5));
                ui.label(egui::RichText::new(format_file_size(lfs.object_size)).size(12.0).color(c.fg2));
                ui.label(egui::RichText::new(status).size(12.0).color(ink));
            });
            let oid = &lfs.oid[..12];
            let object = lfs.previous_oid.as_ref().map_or_else(|| format!("Object {oid}"), |old| format!("Object {} → {oid}", &old[..12]));
            ui.add(egui::Label::new(egui::RichText::new(object).monospace().size(11.5).color(c.fg2)).truncate()).tip(&lfs.oid);
            let message = match (lfs.cached, lfs.matching_worktree_pointer, lfs.restore_eligible) {
                (None, _, _) => "Install or enable Git LFS to recover the stored object.",
                (Some(false), true, _) => "The working file contains a pointer. Download the object before restoring it.",
                (Some(true), true, false) => "GitCraft could not verify this pointer against the staged and committed file. Check those versions and any Git LFS extensions.",
                (Some(true), true, true) => "Restore the working file to replace its pointer with the cached contents.",
                (Some(false), false, _) => "Download this revision's object to the local cache.",
                (Some(true), false, _) => "The object is available in the cache for this revision.",
            };
            ui.add(egui::Label::new(egui::RichText::new(message).size(12.0).color(c.fg2)).wrap());
            if lfs.cached == Some(false) && widgets::button(ui, Kind::Primary, Some(Icon::Download), "Download object", 24.0, !busy).clicked() {
                let action = Action::LfsFetchObject { file: lfs.source_path.clone(), revision: lfs.source_revision.clone(), oid: lfs.oid.clone() };
                later.push(Box::new(move |app| app.act(tab, action)));
            }
            if lfs.restore_eligible
                && widgets::button(ui, Kind::Primary, None, "Restore working file", 24.0, !busy).clicked()
            {
                let action = Action::LfsCheckoutObject { file: target.file.clone(), oid: lfs.oid.clone() };
                later.push(Box::new(move |app| app.act(tab, action)));
            }
            if file.worktree_copy && !lfs.matching_worktree_pointer
                && widgets::link(ui, "Reveal working file", 12.5).clicked()
            {
                let path = target.file.clone();
                later.push(Box::new(move |app| app.reveal_file(tab, &path)));
            }
        });
}

fn binary_file_details(ui: &mut Ui, tab: u64, target: &DiffTarget, file: &FileVersions, allow_large: &mut bool, later: &mut Vec<Later>) {
    let c = p();
    ui.add_space(8.0);
    egui::Frame::new().fill(c.panel).corner_radius(CornerRadius::same(5)).inner_margin(egui::Margin::same(11))
        .outer_margin(egui::Margin::symmetric(8, 0)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let title = if file.too_large {
                format!("File exceeds the {} preview limit", format_file_size(file.preview_limit as u64))
            } else {
                "Binary file".into()
            };
            ui.add(egui::Label::new(egui::RichText::new(title).strong().size(13.5)).wrap());
            ui.horizontal_wrapped(|ui| {
                for (label, size) in [("Before", file.old_size), ("After", file.new_size)] {
                    if let Some(size) = size {
                        ui.label(egui::RichText::new(format!("{label}  {}", format_file_size(size))).size(12.0).color(c.fg2))
                            .tip(format!("{size} bytes"));
                        ui.add_space(10.0);
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                if file.too_large && !*allow_large && widgets::link(ui, "Load preview (up to 20 MiB)", 12.5).clicked() {
                    *allow_large = true;
                }
                if file.worktree_copy && !file.lfs.as_ref().is_some_and(|info| info.matching_worktree_pointer)
                    && widgets::link(ui, "Reveal working file", 12.5).clicked()
                {
                    let path = target.file.clone();
                    later.push(Box::new(move |app| app.reveal_file(tab, &path)));
                }
            });
        });
}

impl App {
    /// The focused editor takes this key, so GitCraft's own shortcut doesn't run.
    pub(super) fn file_editor_shortcut(&self, _ctx: &egui::Context, key: egui::Key, mods: egui::Modifiers) -> bool {
        self.repo(self.active).is_some_and(|r| r.ui.diff.is_some() && r.diff_ui.text.takes_key(key, mods))
    }

    pub(crate) fn open_file_find(&mut self, replace: bool) -> bool {
        let tab = self.active;
        let mode = self.settings.string("diffMode", "hunk");
        let Some(r) = self.repo(tab) else { return false };
        let Some(target) = &r.ui.diff else { return false };
        if r.diff_ui.key != diff_key(target, false) || (replace && !r.diff_ui.editing) {
            return false;
        }
        let key = diff_key(target, r.diff_ui.allow_large);
        let text_file = self.diffs.get(&(tab, key))
            .filter(|entry| r.diff_ui.file_view || mode != "hunk" || entry.limited_hunk())
            .and_then(|entry| entry.versions.as_ref())
            .is_some_and(|versions| matches!(versions, Loaded::Ready(v) if !v.binary && !v.too_large));
        if text_file && let Some(r) = self.repo_mut(tab) {
            r.diff_ui.text.find(replace);
        }
        text_file
    }

    /// Read the file's versions and diff once per target.
    pub(crate) fn want_diff(&mut self, tab: u64, target: DiffTarget, allow_large: bool) {
        let key = diff_key(&target, allow_large);
        if self.diffs.contains_key(&(tab, key.clone())) {
            return;
        }
        let Some(path) = self.repo(tab).map(|r| r.path.clone()) else { return };
        self.diff_reads += 1;
        let generation = self.diff_reads;
        self.diffs.insert((tab, key.clone()), DiffCache { generation, versions: Some(Loaded::Loading), ..Default::default() });
        self.spawn(move || {
            let dir = std::path::Path::new(&path);
            let versions = gitcraft_core::files::versions_with_limit(dir, &target.source, &target.file, target.parent.as_deref(), target.untracked, allow_large);
            let lines = (!versions.too_large && !versions.binary).then(|| gitcraft_core::git::file_diff_opts(dir, &target.source, &target.file, target.untracked, target.parent.as_deref(), false));
            super::Msg::Diff { tab, key, generation, versions: Box::new(versions), lines }
        });
    }

    /// A finished read: it fills the cache entry it was started for, and nothing once that entry
    /// was dropped (the file changed) or replaced by a newer read.
    pub(crate) fn diff_loaded(&mut self, tab: u64, key: String, generation: u64, versions: FileVersions, lines: Option<Vec<DiffLine>>) {
        let Some(entry) = self.diffs.get_mut(&(tab, key.clone())).filter(|e| e.generation == generation) else { return };
        let images = (versions.old_image.is_some() || versions.new_image.is_some()).then(|| [
            versions.old_image.as_deref().and_then(|url| ImageSide::read(&key, "old", url)),
            versions.new_image.as_deref().and_then(|url| ImageSide::read(&key, "new", url)),
        ]);
        entry.images = images;
        entry.versions = Some(Loaded::Ready(versions));
        entry.lines = lines.map(Loaded::Ready);
    }

    /// Save the editor's text to the working-folder copy. Returns whether a save was started.
    pub(crate) fn save_draft(&mut self, tab: u64, utf8: bool) -> bool {
        self.save_draft_format(tab, gitcraft_core::files::SaveFormat { utf8_bom: utf8, line_ending: None }, None)
    }

    fn save_draft_format(&mut self, tab: u64, format: gitcraft_core::files::SaveFormat, reviewed: Option<String>) -> bool {
        let Some(r) = self.repo_mut(tab) else { return false };
        let (Some(target), Some(draft)) = (r.diff_ui.target.clone(), r.diff_ui.draft.clone()) else { return false };
        if r.diff_ui.saving {
            return false;
        }
        r.diff_ui.saving = true;
        let (path, token, editor, edits) = (r.path.clone(), r.diff_ui.token.clone(), r.diff_ui.editor, r.diff_ui.edits);
        self.spawn(move || {
            let dir = std::path::Path::new(&path);
            // The token is of the bytes this save wrote, for the next save of edits made meanwhile.
            let saved = gitcraft_core::files::save_formatted_token(dir, &target.file, &draft, token.as_deref(), format, reviewed.as_deref())
                .map_err(|error| {
                    if reviewed.is_some() && (error.contains("ENCODING_UNREPRESENTABLE") || error.contains("ENCODING_DECODE_LOSS")) {
                        "The file no longer matches the encoding preview. Review the format again before saving.".into()
                    } else {
                        error
                    }
                });
            let (token, result) = match saved {
                Ok(token) => (Some(token), Ok(())),
                Err(error) => (None, Err(error)),
            };
            super::Msg::Saved { tab, file: target.file, editor, edits, token, result }
        });
        true
    }

    fn choose_file_format(&mut self, tab: u64, text: String, token: String) {
        use super::dialogs::{Dialog, Field, FieldKind};
        use gitcraft_core::files::{LineEnding, SaveFormat};
        let Some(repo) = self.repo_mut(tab) else { return };
        let Some(target) = &repo.diff_ui.target else { return };
        let request = super::unique_id();
        repo.diff_ui.format_preview = Some(request);
        let (path, file, editor, edits) = (repo.path.clone(), target.file.clone(), repo.diff_ui.editor, repo.diff_ui.edits);
        let fields = vec![
            Field::new("encoding", "Encoding", FieldKind::Select(vec![
                ("current".into(), "Keep current encoding".into()),
                ("utf8".into(), "UTF-8 with BOM".into()),
            ])),
            Field::new("endings", "Line endings", FieldKind::Select(vec![
                ("current".into(), "Keep normal save behavior".into()),
                ("lf".into(), "Convert all to LF".into()),
                ("crlf".into(), "Convert all to CRLF".into()),
            ])),
        ];
        self.dialog = Some(Dialog::form("Review file format", fields, "Preview", move |app, values| {
            let format = SaveFormat {
                utf8_bom: values.text("encoding") == "utf8",
                line_ending: match values.text("endings").as_str() {
                    "lf" => Some(LineEnding::Lf),
                    "crlf" => Some(LineEnding::Crlf),
                    _ => None,
                },
            };
            app.spawn(move || {
                let preview = gitcraft_core::files::preview_save_format(std::path::Path::new(&path), &file, &text, Some(&token), format);
                super::Msg::Apply(Box::new(move |app| {
                    let current_file = file.clone();
                    let is_current = move |app: &App| app.active == tab && app.repo(tab).is_some_and(|repo| {
                        let diff = &repo.diff_ui;
                        diff.editing && !diff.saving && diff.editor == editor && diff.edits == edits
                            && diff.format_preview == Some(request)
                            && diff.token.as_deref() == Some(token.as_str())
                            && repo.ui.diff.as_ref().is_some_and(|target| target.file == current_file)
                    });
                    if !is_current(app) || app.dialog.is_some() {
                        return;
                    }
                    let preview = match preview {
                        Ok(preview) => preview,
                        Err(error) => {
                            app.dialog = Some(Dialog::info("File format preview unavailable", &error));
                            return;
                        }
                    };
                    let editor_endings = if app.editor_prefs(&app.ctx).crlf { "CRLF" } else { "LF" };
                    let summary = format!(
                        "{file}\n\nRepository decoder · {}\nNew editor lines · {editor_endings}\n\nOn disk\n{} · {} · {} bytes\n\nAfter saving\n{} · {} · {} bytes",
                        preview.configured_encoding, preview.original_encoding, preview.original_lines,
                        preview.original_bytes, preview.output_encoding, preview.output_lines, preview.output_bytes,
                    );
                    app.dialog = Some(Dialog::confirm_with("Preview file format", &summary, "Save Reviewed Format", false, move |app, _| {
                        if !is_current(app) {
                            app.toast(false, "The editor changed. Review the file format again.");
                            return;
                        }
                        if let Some(repo) = app.repo_mut(tab) {
                            repo.diff_ui.draft = Some(text);
                        }
                        app.save_draft_format(tab, format, Some(preview.output_token));
                    }));
                }))
            });
        }).text_value("encoding", "current").text_value("endings", "current"));
    }

    /// A save finished. It ends editing only if the same editor still shows that file with the
    /// text that was saved; edits made meanwhile stay, to be saved over what was written. The
    /// repository is read again either way.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn saved(&mut self, tab: u64, file: String, editor: u64, edits: u64, token: Option<String>, result: Result<(), String>) {
        let same_editor = self.repo(tab).is_some_and(|r| r.diff_ui.editor == editor && r.diff_ui.target.as_ref().is_some_and(|t| t.file == file));
        if same_editor && let Some(r) = self.repo_mut(tab) {
            r.diff_ui.saving = false;
        }
        match result {
            Ok(()) => {
                let mut all_saved = false;
                if same_editor && let Some(r) = self.repo_mut(tab) {
                    if r.diff_ui.edits == edits {
                        r.diff_ui.draft = None;
                        r.diff_ui.editing = false;
                        all_saved = true;
                    } else if token.is_some() {
                        r.diff_ui.token = token;
                    }
                }
                let name = file.rsplit('/').next().unwrap_or(&file).to_owned();
                self.toast(true, format!("Saved {name}"));
                self.diff_changed(tab);
                self.load_repo(tab);
                // Edits made while saving are still unsaved: whatever waited for the save stays put.
                self.left_saved(tab, super::guard::Editor::File, all_saved);
            }
            Err(e) if e.contains("ENCODING_UNREPRESENTABLE") || e.contains("ENCODING_DECODE_LOSS") => {
                let held = self.hold_for_conversion(tab, super::guard::Editor::File);
                self.dialog = Some(super::dialogs::Dialog::confirm_with(
                    "Save this file as UTF-8?",
                    "The current encoding cannot represent every character. The original file is unchanged. Convert this file to UTF-8 with a byte-order mark to preserve your text?",
                    "Save as UTF-8",
                    false,
                    move |app, _| {
                        app.resume_after_conversion(&held);
                        app.save_draft(tab, true);
                    },
                ));
            }
            Err(e) => {
                self.left_saved(tab, super::guard::Editor::File, false);
                self.toast(false, e);
            }
        }
    }

    pub(crate) fn diff_view(&self, ui: &mut Ui, tab: u64, r: &mut RepoTab, target: &DiffTarget, later: &mut Vec<Later>) {
        let c = p();
        let key0 = diff_key(target, false);
        if r.diff_ui.key != key0 {
            // Unsaved text of another file waits for the unsaved-changes prompt (`guard`).
            if super::guard::file_dirty(&r.diff_ui) {
                return;
            }
            let file_view = r.ui.commit_tree_preview.as_ref() == Some(target);
            r.diff_ui = DiffUi { key: key0, target: Some(target.clone()), file_view, editor: super::unique_id(), ..Default::default() };
        }
        let key = diff_key(target, r.diff_ui.allow_large);
        let cache = self.diffs.get(&(tab, key.clone()));
        if cache.is_none() {
            let (t, large) = (target.clone(), r.diff_ui.allow_large);
            later.push(Box::new(move |app| app.want_diff(tab, t, large)));
        }
        let v = match cache.and_then(|c| c.versions.as_ref()) {
            Some(Loaded::Ready(v)) => Some(v),
            _ => None,
        };
        let requested_mode = self.settings.string("diffMode", "hunk");
        let limited_hunk = requested_mode == "hunk" && cache.is_some_and(DiffCache::limited_hunk);
        let mode = if limited_hunk { "inline" } else { requested_mode.as_str() };
        let ignore_ws = self.settings.flag("ignoreWhitespace", false);
        let wrap = self.settings.flag("wordWrap", false);
        let status_list = match target.source {
            DiffSource::Unstaged => Some(&r.view.as_ref().expect("view").data.status.unstaged),
            DiffSource::Staged => Some(&r.view.as_ref().expect("view").data.status.staged),
            _ => None,
        };
        let commit_status = match &target.source {
            DiffSource::Commit(sha) => {
                let alternate_key = r.ui.merge_diff_parent.as_ref().filter(|(commit, parent)| commit == sha && target.parent.as_ref() == Some(parent));
                if let Some((_, parent)) = alternate_key {
                    match r.range_files.get(&(parent.clone(), sha.clone())) {
                        Some(Loaded::Ready(files)) => files.iter().find(|file| file.path == target.file).map(|file| file.status),
                        _ => None,
                    }
                } else {
                    match r.commit_files.get(sha) {
                        Some(Loaded::Ready(files)) => files.iter().find(|file| file.change.path == target.file).map(|file| file.change.status),
                        _ => None,
                    }
                }
            }
            _ => None,
        };
        let in_list = status_list.is_some_and(|l| l.iter().any(|f| f.path == target.file));
        let can_stage = target.source == DiffSource::Unstaged && in_list;
        let can_unstage = target.source == DiffSource::Staged && in_list;
        let status = status_list.and_then(|l| l.iter().find(|f| f.path == target.file)).map(|f| f.status).or(commit_status).unwrap_or_else(|| {
            if r.ui.commit_tree_preview.as_ref() == Some(target) { ' ' } else if target.untracked { '?' } else { 'M' }
        });
        let (dir, name) = match target.file.rfind('/') {
            Some(i) => (&target.file[..=i], &target.file[i + 1..]),
            None => ("", target.file.as_str()),
        };
        let lines = match cache.and_then(|c| c.lines.as_ref()) {
            Some(Loaded::Ready(l)) => Some(l),
            _ => None,
        };
        let added = lines.map_or(0, |l| l.iter().filter(|x| x.kind == DiffLineKind::Added).count());
        let removed = lines.map_or(0, |l| l.iter().filter(|x| x.kind == DiffLineKind::Removed).count());
        let lockable = v.is_some_and(|v| v.lockable);
        let lock = r.side.locks.as_ref().and_then(|l| l.as_ref().ok()).and_then(|l| l.iter().find(|x| x.path == target.file).cloned());
        if lockable && r.side.locks.is_none() {
            later.push(Box::new(move |app| app.want_lfs_locks(tab)));
        }
        let can_edit_locked = !lockable || lock.as_ref().is_some_and(|l| l.ours);
        let editable = v.is_some_and(|v| v.editable && !v.binary) && can_edit_locked;
        let w = ui.available_width();
        if v.is_some_and(|v| v.decoding_loss) {
            let (bar, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
            ui.painter().rect_filled(bar, CornerRadius::ZERO, super::theme::WARN.gamma_multiply(0.1));
            ui.painter().text(pos2(bar.left() + 12.0, bar.center().y), Align2::LEFT_CENTER, "Some bytes could not be decoded. Choose the correct repository encoding before editing.", FontId::proportional(12.0), super::theme::WARN);
        }
        // Path bar.
        let (bar, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
        ui.painter().rect_filled(bar, CornerRadius::ZERO, c.toolbar.gamma_multiply(0.6));
        ui.painter().line_segment([bar.left_bottom(), bar.right_bottom()], Stroke::new(1.0, c.black(0.3)));
        let path_icon = Rect::from_min_size(pos2(bar.left() + 12.0, bar.center().y - 7.0), Vec2::splat(14.0));
        if status == ' ' {
            icons::paint(ui, path_icon, Icon::FileText, 14.0, c.fg2);
        } else {
            widgets::status_mark(ui, path_icon, status);
        }
        let mut right = bar.right() - 8.0;
        let back = Rect::from_min_size(pos2(right - 24.0, bar.center().y - 12.0), Vec2::splat(24.0));
        let return_label = match target.source {
            DiffSource::Commit(_) => "Back to commit details (Esc)",
            DiffSource::Range(..) => "Back to comparison (Esc)",
            _ => "Back to working changes (Esc)",
        };
        let return_button = ui.interact(back, ui.scope_id().with("diff_close"), Sense::click()).tip(return_label);
        return_button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), return_label));
        icons::paint(ui, back, Icon::ArrowLeft, 16.0, if return_button.hovered() { c.white(1.0) } else { c.fg2 });
        if return_button.clicked() {
            r.ui.diff = None;
        }
        right -= 30.0;
        let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(bar.left() + 32.0, bar.top()), pos2(right, bar.bottom()))).layout(egui::Layout::right_to_left(egui::Align::Center)));
        bar_ui.spacing_mut().item_spacing.x = 8.0;
        if can_unstage && widgets::small(&mut bar_ui, Kind::Danger, "Unstage File").clicked() {
            let f = target.file.clone();
            later.push(Box::new(move |app| app.act_quiet(tab, Action::Unstage { paths: vec![f] }, true)));
        }
        if can_stage && widgets::small(&mut bar_ui, Kind::Success, "Stage File").clicked() {
            let f = target.file.clone();
            later.push(Box::new(move |app| app.act_quiet(tab, Action::Stage { paths: vec![f] }, true)));
        }
        let spare_metadata = w >= 320.0 || !(can_stage || can_unstage);
        if let Some(v) = v && spare_metadata {
            let encoding = if v.binary { "Binary" } else { v.encoding.as_str() };
            bar_ui.label(egui::RichText::new(encoding).size(11.0).color(c.fg3));
        }
        // Lines removed and added: from the hunks, or from the whole-file comparison in the
        // Inline and Split views.
        let counts = if mode == "hunk" {
            lines.map(|_| (removed, added))
        } else {
            r.diff_ui.text.counts()
        };
        if let Some((removed, added)) = counts.filter(|_| !r.diff_ui.file_view && spare_metadata) {
            bar_ui.label(egui::RichText::new(format!("−{removed}")).size(11.5).color(REMOVED));
            bar_ui.label(egui::RichText::new(format!("+{added}")).size(11.5).color(GOOD));
        }
        let rest = bar_ui.available_width();
        let mut job = egui::text::LayoutJob::default();
        job.append(dir, 0.0, egui::TextFormat::simple(FontId::proportional(13.0), c.fg2));
        job.append(name, 0.0, egui::TextFormat::simple(FontId::proportional(13.0), c.white(1.0)));
        job.wrap = egui::text::TextWrapping::truncate_at_width(rest);
        let g = ui.painter().layout_job(job);
        ui.painter().galley(pos2(bar.left() + 34.0, bar.center().y - g.size().y / 2.0), g, c.fg);
        if let Some(old) = v.and_then(|v| v.original_path.as_deref()) {
            rename_paths(ui, old, &target.file, later);
        }
        let compact = w < 550.0;
        let popup_was_open = egui::Popup::is_any_open(ui.ctx());
        let toggle = |ui: &mut Ui, icon: Icon, tip: &str, on: bool| -> bool {
            let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 22.0), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, tip));
            if on {
                ui.painter().rect_filled(rect, CornerRadius::same(3), ACCENT.gamma_multiply(0.3));
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, CornerRadius::same(3), c.white(0.1));
            }
            icons::paint(ui, rect, icon, 14.0, if on || resp.hovered() { c.white(1.0) } else { c.fg2 });
            resp.tip(tip).clicked()
        };
        let (next, prev) = egui::Frame::new()
            .fill(c.toolbar)
            .inner_margin(egui::Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(5.0, 4.0);
                let show_diff_controls = !r.diff_ui.file_view;
                let (next, prev) = ui.horizontal_wrapped(|ui| {
                    let prev = show_diff_controls && toggle(ui, Icon::ArrowUp, "Previous change", false);
                    let next = show_diff_controls && toggle(ui, Icon::ArrowDown, "Next change", false);
                    for (label, file_view) in [("File View", true), ("Diff View", false)] {
                        if ui.selectable_label(r.diff_ui.file_view == file_view, label).clicked() && r.diff_ui.file_view != file_view {
                            r.diff_ui.file_view = file_view;
                        }
                    }
                    let modes = [("hunk", Icon::Rows3, "Hunk View"), ("inline", Icon::TextQuote, "Inline View"), ("split", Icon::Columns2, "Split View")];
                    if compact {
                        let display = widgets::button(ui, Kind::Default, Some(Icon::Settings2), "Display", 22.0, true).tip("Diff display settings");
                        egui::Popup::menu(&display).show(|ui| {
                            if ui.selectable_label(wrap, "Word Wrap").clicked() {
                                later.push(Box::new(move |app| app.settings.set("wordWrap", !wrap)));
                                ui.close();
                            }
                            if show_diff_controls {
                                if ui.selectable_label(ignore_ws, "Ignore Leading/Trailing Whitespace").clicked() {
                                    later.push(Box::new(move |app| app.settings.set("ignoreWhitespace", !ignore_ws)));
                                    ui.close();
                                }
                                ui.separator();
                                for (mode, _, label) in modes {
                                    if ui.selectable_label(requested_mode == mode, label).clicked() {
                                        later.push(Box::new(move |app| app.settings.set("diffMode", mode)));
                                        ui.close();
                                    }
                                }
                            }
                        });
                    } else {
                        if toggle(ui, Icon::WrapText, "Word Wrap", wrap) {
                            later.push(Box::new(move |app| app.settings.set("wordWrap", !wrap)));
                        }
                        if show_diff_controls {
                            if toggle(ui, Icon::Pilcrow, "Ignore Leading/Trailing Whitespace", ignore_ws) {
                                later.push(Box::new(move |app| app.settings.set("ignoreWhitespace", !ignore_ws)));
                            }
                            for (mode, icon, label) in modes {
                                if toggle(ui, icon, label, requested_mode == mode) {
                                    later.push(Box::new(move |app| app.settings.set("diffMode", mode)));
                                }
                            }
                        }
                    }
                    if !show_diff_controls {
                        let markdown = is_markdown(&target.file) && v.is_some_and(|v| !v.binary && !v.too_large) && !r.diff_ui.editing;
                        if markdown && toggle(ui, Icon::FileText, if r.diff_ui.md_preview { "Show the Markdown code" } else { "Preview the Markdown" }, r.diff_ui.md_preview) {
                            r.diff_ui.md_preview = !r.diff_ui.md_preview;
                        }
                        if v.is_some_and(|v| !v.binary && !v.too_large) && toggle(ui, Icon::Search, "Find in file", r.diff_ui.text.find_open()) {
                            r.diff_ui.text.find(false);
                        }
                    }
                    (next, prev)
                }).inner;
                ui.horizontal_wrapped(|ui| {
                    if lockable {
                        let text = match (&lock, &r.side.locks) {
                            (Some(l), _) if l.ours => "LFS locked by you".to_owned(),
                            (Some(l), _) => format!("LFS locked by {}", if l.owner.is_empty() { "another user" } else { &l.owner }),
                            (None, Some(Err(_))) => "Could not verify LFS lock".into(),
                            (None, None) => "Checking LFS lock…".into(),
                            (None, Some(Ok(_))) => "LFS read-only".into(),
                        };
                        ui.label(egui::RichText::new(text).size(11.0).color(c.fg3));
                        if lock.is_none() && matches!(r.side.locks, Some(Ok(_))) && widgets::small(ui, Kind::Default, "Lock file").clicked() {
                            let f = target.file.clone();
                            later.push(Box::new(move |app| app.act(tab, Action::LfsLock { path: f })));
                        }
                    }
                    if editable && !r.diff_ui.editing {
                        let label = if target.source == DiffSource::Staged { "Edit in Working Directory" } else { "Edit This File" };
                        if widgets::button(ui, Kind::Primary, Some(Icon::Pencil), label, 22.0, true).tip("Edit the working-folder copy of this file").clicked() {
                            r.diff_ui.token = v.and_then(|v| v.new_token.clone());
                            r.diff_ui.editor = super::unique_id();
                            r.diff_ui.editing = true;
                            r.diff_ui.file_view = true;
                        }
                    }
                    if r.diff_ui.editing {
                        if widgets::button(ui, Kind::Success, Some(Icon::Save), "Save Changes", 22.0, r.diff_ui.draft.is_some()).tip("Save (Ctrl+S)").clicked() {
                            later.push(Box::new(move |app| {
                                app.save_draft(tab, false);
                            }));
                        }
                        if widgets::button(ui, Kind::Default, None, "Cancel", 22.0, true).clicked() {
                            if r.diff_ui.draft.is_none() {
                                r.diff_ui.editing = false;
                            } else {
                                later.push(Box::new(move |app| {
                                    app.ask_unsaved(vec![tab], true, Box::new(|_| {}));
                                }));
                            }
                        }
                        if widgets::small(ui, Kind::Default, "Review Format…").clicked()
                            && let Some(token) = r.diff_ui.token.clone()
                            && let Some(text) = r.diff_ui.draft.clone().or_else(|| v.and_then(|v| v.new.clone()))
                        {
                            later.push(Box::new(move |app| app.choose_file_format(tab, text, token)));
                        }
                    }
                    let src = source_label(&target.source);
                    ui.label(egui::RichText::new(src).size(12.0).monospace().color(c.fg2));
                    ui.add_space(6.0);
                    if !r.diff_ui.editing {
                        let historical = match &target.source {
                        DiffSource::Commit(sha) => Some(if status == 'D' { target.parent.clone().unwrap_or_else(|| format!("{sha}^")) } else { sha.clone() }),
                        DiffSource::Range(_, to) if to != WORKDIR => Some(to.clone()),
                        _ => None,
                        };
                        for (label, mode) in [("Blame", super::repo::HistoryMode::Blame), ("History", super::repo::HistoryMode::History)] {
                            if widgets::small(ui, Kind::Default, label).clicked() {
                                let (file, start) = (target.file.clone(), historical.clone());
                                later.push(Box::new(move |app| app.open_history_at(tab, &file, mode, start)));
                            }
                        }
                        if historical.is_some() && v.is_none_or(|versions| versions.lfs.is_none())
                            && widgets::small(ui, Kind::Default, "Open Working Copy").tip("Open the current file in your configured editor").clicked()
                        {
                            let file = target.file.clone();
                            later.push(Box::new(move |app| {
                                if app.repo(tab).is_some_and(|repo| std::path::Path::new(&repo.path).join(&file).is_file()) {
                                    app.open_in_editor(tab, Some(&file));
                                } else {
                                    app.toast(false, "This file does not exist in the working directory.");
                                }
                            }));
                        }
                    }
                });
                (next, prev)
            }).inner;
        // Keys: Esc closes, S / U stage and unstage, Ctrl+S saves.
        let typing = ui.ctx().egui_wants_keyboard_input();
        if !super::dialog_open(ui.ctx()) && !popup_was_open && !egui::Popup::is_any_open(ui.ctx()) {
            let (esc, s_key, u_key, save) = ui.input(|i| (i.key_pressed(egui::Key::Escape), i.key_pressed(egui::Key::S) && i.modifiers.is_none(), i.key_pressed(egui::Key::U) && i.modifiers.is_none(), i.key_pressed(egui::Key::S) && i.modifiers.command));
            if save && r.diff_ui.editing && r.diff_ui.draft.is_some() {
                later.push(Box::new(move |app| {
                    app.save_draft(tab, false);
                }));
            }
            if !typing {
                if esc && !r.diff_ui.editing {
                    r.ui.diff = None;
                }
                if s_key && can_stage {
                    let f = target.file.clone();
                    later.push(Box::new(move |app| app.act_quiet(tab, Action::Stage { paths: vec![f] }, true)));
                }
                if u_key && can_unstage {
                    let f = target.file.clone();
                    later.push(Box::new(move |app| app.act_quiet(tab, Action::Unstage { paths: vec![f] }, true)));
                }
            }
        }
        // Body.
        let note = |ui: &mut Ui, text: &str, error: bool| {
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.add(egui::Label::new(egui::RichText::new(text).size(13.0).color(if error { REMOVED } else { c.fg3 })).wrap());
            });
        };
        let Some(v) = v else {
            note(ui, "Loading…", false);
            return;
        };
        if let Some(lfs) = &v.lfs {
            lfs_file_details(ui, tab, target, v, lfs, r.running.is_some(), later);
        }
        if v.too_large {
            binary_file_details(ui, tab, target, v, &mut r.diff_ui.allow_large, later);
            return;
        }
        if !r.diff_ui.file_view
            && let Some(mode_change) = lines.and_then(|lines| lines.iter().find(|line| line.kind == DiffLineKind::Meta && line.text.starts_with("File mode changed from ")))
        {
            note(ui, &mode_change.text, false);
            if lines.is_some_and(|lines| lines.iter().all(|line| line.kind == DiffLineKind::Meta)) {
                return;
            }
        }
        if let Some(images) = cache.and_then(|c| c.images.as_ref()) {
            if v.lfs.is_none() {
                binary_file_details(ui, tab, target, v, &mut r.diff_ui.allow_large, later);
            }
            return image_diff(ui, tab, &key, images);
        }
        if v.binary {
            if v.lfs.is_none() {
                binary_file_details(ui, tab, target, v, &mut r.diff_ui.allow_large, later);
            }
            return;
        }
        let editing = r.diff_ui.editing && can_edit_locked;
        let generation = cache.map_or(0, |entry| entry.generation);
        if r.diff_ui.file_view && r.diff_ui.md_preview && !editing && is_markdown(&target.file) {
            let text = v.new.as_deref().or(v.old.as_deref()).unwrap_or("");
            egui::ScrollArea::vertical().id_salt(("md_preview", &key)).auto_shrink([false, false]).show(ui, |ui| {
                egui::Frame::new().inner_margin(egui::Margin::same(16)).show(ui, |ui| {
                    if let Some(link) = super::markdown::show(ui, text, "") {
                        later.push(Box::new(move |app| app.open_url(&link)));
                    }
                });
            });
            return;
        }
        if r.diff_ui.file_view {
            let prefs = self.editor_prefs(ui.ctx());
            let base = v.new.as_deref().or(v.old.as_deref()).unwrap_or("");
            text_editor::file_view(ui, &mut r.diff_ui, &target.file, base, generation, editing, wrap, &prefs);
            return;
        }
        if mode != "hunk" {
            if limited_hunk {
                ui.label("This diff exceeded the hunk limit. Showing the full comparison with file-level actions.");
            }
            let prefs = self.editor_prefs(ui.ctx());
            let step = if next { Some(true) } else if prev { Some(false) } else { None };
            let shown = Comparison {
                file: &target.file,
                old: v.old.as_deref().unwrap_or(""),
                new: v.new.as_deref().unwrap_or(""),
                generation,
                editable: editing,
                split: mode == "split",
                wrap,
                ignore_whitespace: ignore_ws,
                step,
            };
            return comparison(ui, &mut r.diff_ui, Slot::Diff, shown, &prefs);
        }
        let Some(lines) = lines else { return note(ui, "Loading diff…", false) };
        if lines.is_empty() {
            return note(ui, "No text changes to show.", false);
        }
        let actions = (can_stage || can_unstage || matches!(target.source, DiffSource::Commit(_))) && !ignore_ws;
        let (hunk_actions, line_action): HunkActions = match &target.source {
            _ if !actions => (&[], |_, _| String::new()),
            DiffSource::Unstaged if target.untracked => (&["Stage Hunk", "Discard Hunk"], unstaged_lines),
            DiffSource::Unstaged => (&["Stage Hunk", "Discard Hunk", "Stash Hunk"], unstaged_lines),
            DiffSource::Staged => (&["Unstage Hunk"], |_, n| format!("Unstage {n} Line{}", plural(n))),
            DiffSource::Commit(_) => (&["Revert Hunk in Working Tree"], |_, n| format!("Revert {n} Line{} in Working Tree", plural(n))),
            _ => (&[], |_, _| String::new()),
        };
        let prefs = self.editor_prefs(ui.ctx());
        let shown = Hunks {
            file: &target.file,
            old: v.old.as_deref().unwrap_or(""),
            new: v.new.as_deref().unwrap_or(""),
            lines,
            generation,
            wrap,
            ignore_whitespace: ignore_ws,
            step: if next { Some(true) } else if prev { Some(false) } else { None },
            hunk_actions,
            line_action: &line_action,
        };
        let Some(HunkPick { action, hunk, lines: picked }) = hunks(ui, &mut r.diff_ui, shown, &prefs) else { return };
        let expected = lines.to_vec();
        let (file, untracked) = (target.file.clone(), target.untracked);
        match (&target.source, action) {
            (DiffSource::Unstaged, 0) => {
                let action = Action::Patch { file, untracked, op: PatchOp::Stage, hunk, lines: picked, expected };
                later.push(Box::new(move |app| app.act_quiet(tab, action, true)));
            }
            (DiffSource::Unstaged, 1) => {
                let title = match &picked {
                    Some(l) => format!("Discard {} line{}?", l.len(), plural(l.len())),
                    None => "Discard this hunk?".into(),
                };
                let action = Action::Patch { file, untracked, op: PatchOp::Discard, hunk, lines: picked, expected };
                later.push(Box::new(move |app| app.confirm_act(tab, &title, "These changes are removed from the working folder. You can bring them back with Undo.", "Discard", action)));
            }
            (DiffSource::Unstaged, _) => {
                let action = Action::StashHunk { file, hunk, lines: picked, expected };
                later.push(Box::new(move |app| app.act(tab, action)));
            }
            (DiffSource::Staged, _) => {
                let action = Action::Patch { file, untracked, op: PatchOp::Unstage, hunk, lines: picked, expected };
                later.push(Box::new(move |app| app.act_quiet(tab, action, true)));
            }
            (DiffSource::Commit(sha), _) => {
                let action = Action::RevertHunk { sha: sha.clone(), parent: target.parent.clone(), file, hunk, lines: picked };
                later.push(Box::new(move |app| app.act(tab, action)));
            }
            _ => {}
        }
    }
}

/// The Hunk view's actions on each hunk, and the label of each on picked lines (from its index
/// and the number of lines).
type HunkActions = (&'static [&'static str], fn(usize, usize) -> String);

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The Hunk view's actions on picked lines of a working-folder change.
fn unstaged_lines(action: usize, n: usize) -> String {
    let verb = ["Stage", "Discard"].get(action).copied();
    match verb {
        Some(verb) => format!("{verb} {n} Line{}", plural(n)),
        None => format!("Stash {n} Selected Line{}", plural(n)),
    }
}

struct ImageSide {
    image: egui::Image<'static>,
    dimensions: Option<(u32, u32)>,
}

impl ImageSide {
    fn read(key: &str, side: &str, url: &str) -> Option<Self> {
        use std::hash::{Hash, Hasher};
        let bytes = data_url_bytes(url)?;
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hash);
        let uri = preview_uri(key, side, hash.finish(), &bytes);
        let dimensions = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format().ok().and_then(|reader| reader.into_dimensions().ok());
        let image = egui::Image::from_bytes(uri, bytes).fit_to_fraction(Vec2::splat(1.0));
        Some(Self { image, dimensions })
    }

    fn dimensions_label(&self) -> Option<String> {
        self.dimensions.map(|(width, height)| format!("{width} × {height} px"))
    }
}

#[derive(Clone)]
struct ImageCompare {
    zoom_percent: Option<u16>,
    pan: Vec2,
    overlay: bool,
    opacity: u8,
}

impl Default for ImageCompare {
    fn default() -> Self {
        Self { zoom_percent: None, pan: Vec2::ZERO, overlay: false, opacity: 50 }
    }
}

fn image_diff(ui: &mut Ui, tab: u64, key: &str, images: &[Option<ImageSide>; 2]) {
    let id = ui.scope_id().with(("compare-images", tab, key));
    let mut view = ui.data_mut(|data| data.get_temp::<ImageCompare>(id)).unwrap_or_default();
    let both = images.iter().all(Option::is_some);
    view.overlay &= both;
    ui.horizontal_wrapped(|ui| {
        if both {
            for (label, overlay) in [("Side by side", false), ("Overlay", true)] {
                let kind = if view.overlay == overlay { Kind::Primary } else { Kind::Default };
                if widgets::button(ui, kind, None, label, 24.0, true).clicked() {
                    view.overlay = overlay;
                }
            }
            ui.separator();
        }
        let fit_kind = if view.zoom_percent.is_none() { Kind::Primary } else { Kind::Default };
        if widgets::button(ui, fit_kind, None, "Fit", 24.0, true).clicked() {
            view.zoom_percent = None;
            view.pan = Vec2::ZERO;
        }
        if widgets::button(ui, Kind::Default, None, "Actual size", 24.0, true).on_hover_text("Show one image pixel per screen pixel").clicked() {
            view.zoom_percent = Some(100);
            view.pan = Vec2::ZERO;
        }
        let mut zoom = view.zoom_percent.unwrap_or(100);
        let zoom_slider = egui::Slider::new(&mut zoom, 10..=400).suffix("%").text("Linked zoom").show_value(view.zoom_percent.is_some());
        if ui.add(zoom_slider).changed() {
            view.zoom_percent = Some(zoom);
        }
        if view.overlay {
            ui.separator();
            ui.add(egui::Slider::new(&mut view.opacity, 0..=100).suffix("%").text("After opacity"));
        }
    });
    ui.add_space(8.0);

    // Resolve cached textures at a bounded SVG raster size. Raster image sizes use the file
    // headers, so fit and 100% are independent of the panel width and desktop scaling.
    let textures = images.each_ref().map(|side| side.as_ref().map(|side| {
        side.image.load_for_size(ui.ctx(), Vec2::splat(1024.0 / ui.pixels_per_point()))
    }));
    let sizes = std::array::from_fn::<_, 2, _>(|index| {
        let pixels = images[index].as_ref().and_then(|side| side.dimensions);
        pixels.map(|(width, height)| vec2(width as f32, height as f32)).or_else(|| {
            textures[index].as_ref()?.as_ref().ok()?.size()
        }).unwrap_or(Vec2::ZERO)
    });
    let world = sizes[0].max(sizes[1]);
    let gap = 8.0;
    let width = ui.available_width();
    let canvas_width = if view.overlay { width } else { (width - gap) / 2.0 }.max(1.0);
    let canvas_height = (ui.available_height() - 26.0).max(1.0);
    let canvas = vec2(canvas_width, canvas_height);
    let usable = (canvas - Vec2::splat(20.0)).max(Vec2::splat(1.0));
    let fit = (usable.x / world.x.max(1.0)).min(usable.y / world.y.max(1.0));
    let scale = view.zoom_percent.map(|zoom| f32::from(zoom) / 100.0 / ui.pixels_per_point()).unwrap_or(fit);
    let pan_limit = ((world * scale - canvas) * 0.5).max(Vec2::ZERO);
    let label = |index: usize| {
        let side = if index == 0 { "Before" } else { "After" };
        images[index].as_ref().and_then(ImageSide::dimensions_label)
            .map_or_else(|| side.to_owned(), |dimensions| format!("{side}  ·  {dimensions}"))
    };
    let mut rectangles = Vec::with_capacity(2);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let panels = if view.overlay { 1 } else { 2 };
        for index in 0..panels {
            ui.vertical(|ui| {
                ui.allocate_ui_with_layout(vec2(canvas_width, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let heading = if view.overlay { format!("{}     /     {}", label(0), label(1)) } else { label(index) };
                    ui.add(egui::Label::new(egui::RichText::new(&heading).size(12.0).color(p().fg2)).truncate()).on_hover_text(heading);
                });
                let (rect, response) = ui.allocate_exact_size(canvas, Sense::drag());
                if pan_limit != Vec2::ZERO {
                    view.pan += response.drag_delta();
                    response.on_hover_cursor(egui::CursorIcon::Grab).on_hover_text("Drag to pan both images");
                }
                rectangles.push(rect);
            });
        }
    });
    view.pan = view.pan.clamp(-pan_limit, pan_limit);
    for (index, rect) in rectangles.into_iter().enumerate() {
        let painter = ui.painter().with_clip_rect(rect);
        paint_image_backdrop(&painter, rect);
        let origin = rect.center() + view.pan - world * scale * 0.5;
        let sides: &[usize] = if view.overlay { &[0, 1] } else if index == 0 { &[0] } else { &[1] };
        for &side in sides {
            match &textures[side] {
                Some(Ok(egui::load::TexturePoll::Ready { texture })) => {
                    let opacity = if view.overlay && side == 1 { f32::from(view.opacity) / 100.0 } else { 1.0 };
                    painter.image(texture.id, Rect::from_min_size(origin, sizes[side] * scale),
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(opacity));
                }
                state => {
                    let message = match state {
                        None => "No image",
                        Some(Ok(_)) => "Loading image…",
                        Some(Err(_)) => "Could not preview this image",
                    };
                    painter.text(rect.center(), Align2::CENTER_CENTER, message, FontId::proportional(12.0), p().fg3);
                }
            }
        }
        painter.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, p().white(0.1)), StrokeKind::Inside);
    }
    ui.data_mut(|data| data.insert_temp(id, view));
}

fn paint_image_backdrop(painter: &egui::Painter, rect: Rect) {
    let cell = 16.0;
    let (a, b) = (Color32::from_rgb(0x2a, 0x2d, 0x34), Color32::from_rgb(0x22, 0x25, 0x2b));
    painter.rect_filled(rect, CornerRadius::ZERO, b);
    for row in 0..(rect.height() / cell).ceil() as usize {
        for col in (row % 2..(rect.width() / cell).ceil() as usize).step_by(2) {
            let at = pos2(rect.left() + col as f32 * cell, rect.top() + row as f32 * cell);
            painter.rect_filled(Rect::from_min_size(at, Vec2::splat(cell)), CornerRadius::ZERO, a);
        }
    }
}

/// The cache name of a previewed picture. egui's loaders pick a decoder from the extension, so an SVG's name ends in
/// `.svg`, after the content hash that keeps a changed picture from being shown from the cache.
fn preview_uri(key: &str, side: impl std::fmt::Display, id: u64, bytes: &[u8]) -> String {
    let svg = key.to_ascii_lowercase().ends_with(".svg") || bytes.iter().take(2048).copied().collect::<Vec<u8>>().windows(4).any(|w| w.eq_ignore_ascii_case(b"<svg"));
    format!("bytes://{key}-{side}-{id:016x}{}", if svg { ".svg" } else { "" })
}

/// Whether File View can show this file rendered as Markdown.
fn is_markdown(file: &str) -> bool {
    let lower = file.to_ascii_lowercase();
    [".md", ".markdown", ".mdown", ".mkd"].iter().any(|ext| lower.ends_with(ext))
}
