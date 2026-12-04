//! The File view, the editor of the working-folder copy, the Inline / Split comparisons and the
//! Hunk view, drawn by rustext's `CodeEditor` and `DiffEditor`. The Hunk view shows Git's own
//! hunks, so the lines picked there are numbered as Git's patch numbers them.

use super::DiffUi;
use crate::app::App;
use crate::app::theme::p;
use crate::app::widgets::REMOVED;
use egui::{FontId, Ui};
use rustext_core::indentation::Indentation;
use gitcraft_core::git::{DiffLine, DiffLineKind};
use rustext_core::{EditingConfig, EditorState, LanguageConfiguration, LineEnding, NewLineEnding, Text};
use rustext_diff::{CollapseOptions, DiffOptions, LineSelection, git_hunk_picks, unified_diff};
use rustext_egui::code_editor::{LineNumbers, WordWrap};
use rustext_egui::{CodeEditor, DiffDocument, DiffEditor, DiffViewConfig, DiffViewMode, EditorTheme, EditorView, Keymap, ViewConfig};
use rustext_syntax::{LanguageRegistry, SyntaxHighlighter, SyntaxTheme};

pub struct EditorPrefs {
    pub font: FontId,
    /// Tab inserts spaces up to the next multiple of this.
    pub tab: usize,
    /// New lines typed or pasted are CRLF.
    pub crlf: bool,
    pub syntax: bool,
    pub numbers: bool,
}

impl App {
    pub(in crate::app) fn editor_prefs(&self, ctx: &egui::Context) -> EditorPrefs {
        let size = (self.settings.num("editorFontSize", 12.0) as f32).clamp(8.0, 32.0);
        let name = self.settings.string("editorFontFamily", "");
        EditorPrefs {
            font: crate::app::fonts::preferred(ctx, &name, size),
            tab: (self.settings.num("editorTabSize", 4.0) as usize).clamp(1, 16),
            crlf: self.settings.string("editorEol", if cfg!(windows) { "crlf" } else { "lf" }) == "crlf",
            syntax: self.settings.flag("editorSyntax", true),
            numbers: self.settings.flag("editorLineNumbers", true),
        }
    }
}

thread_local! {
    static LANGUAGES: LanguageRegistry = LanguageRegistry::new();
}

/// The editors open in a diff panel. Each is made again when the file (its read), the editor
/// session or the edits made elsewhere change.
#[derive(Default)]
pub struct TextViews {
    file: Option<FileText>,
    diff: Option<DiffText>,
    history: Option<DiffText>,
    hunks: Option<HunkText>,
    keymap: Option<Keymap>,
    /// An editor had the keyboard focus last frame: its shortcuts win over GitCraft's.
    focused: bool,
    /// That editor was in the middle of a key sequence (Ctrl+K …): it takes every key.
    pending: bool,
    /// Find (or Find and Replace) was asked for from outside the editor.
    open_find: Option<bool>,
}

/// Which read and editor session a view shows.
type ViewKey = (u64, u64);

struct Highlighting {
    stylers: Vec<SyntaxHighlighter>,
    dark: bool,
}

impl Highlighting {
    fn new(file: &str, first_line: &str, sides: usize, enabled: bool, dark: bool) -> (Option<Self>, LanguageConfiguration) {
        LANGUAGES.with(|languages| {
            let language = languages.detect(file, first_line);
            let configuration = language.configuration.clone();
            let stylers = enabled.then(|| Self {
                stylers: (0..sides).map(|_| SyntaxHighlighter::new(languages, language.clone(), syntax_theme(dark))).collect(),
                dark,
            });
            (stylers, configuration)
        })
    }

    fn follow_theme(this: &mut Option<Self>, dark: bool) {
        if let Some(highlighting) = this.as_mut().filter(|h| h.dark != dark) {
            highlighting.stylers.iter_mut().for_each(|styler| styler.set_theme(syntax_theme(dark)));
            highlighting.dark = dark;
        }
    }
}

struct FileText {
    key: ViewKey,
    /// The `DiffUi::edits` this text includes: edits made in another view replace it.
    edits: u64,
    state: EditorState,
    view: EditorView,
    highlighting: Option<Highlighting>,
}

struct DiffText {
    key: ViewKey,
    edits: u64,
    document: DiffDocument,
    highlighting: Option<Highlighting>,
}

/// Git's diff of the file in the Hunk view. Kept while the file is open: a new read of the diff
/// replaces its texts and hunks, and the view stays where it was.
struct HunkText {
    editor: u64,
    generation: u64,
    /// Git's diff as a patch, which numbers the picked lines.
    patch: String,
    /// The changed lines of each of Git's hunks, by their index in the hunk's body.
    changed: Vec<Vec<usize>>,
    /// The texts match Git's diff, so its hunks are shown and can be staged.
    from_git: bool,
    document: DiffDocument,
    highlighting: Option<Highlighting>,
}

fn syntax_theme(dark: bool) -> SyntaxTheme {
    if dark { SyntaxTheme::dark_modern() } else { SyntaxTheme::light_modern() }
}

fn editor_theme() -> EditorTheme {
    let c = p();
    let mut theme = if c.dark { EditorTheme::dark() } else { EditorTheme::light() };
    theme.background = c.app;
    theme.gutter_background = c.app;
    theme
}

fn editing_config(prefs: &EditorPrefs, read_only: bool) -> EditingConfig {
    EditingConfig {
        read_only,
        indentation: Indentation { tab_size: prefs.tab, insert_spaces: true },
        new_line_ending: NewLineEnding::Fixed(if prefs.crlf { LineEnding::CrLf } else { LineEnding::Lf }),
        ..EditingConfig::default()
    }
}

fn view_config(prefs: &EditorPrefs, wrap: bool) -> ViewConfig {
    ViewConfig {
        font_family: prefs.font.family.clone(),
        font_size: prefs.font.size,
        line_numbers: if prefs.numbers { LineNumbers::On } else { LineNumbers::Off },
        word_wrap: if wrap { WordWrap::Viewport } else { WordWrap::Off },
        minimap: false,
        ..ViewConfig::default()
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

/// The text a view shows: the edit in progress, or the file as read.
fn shown<'a>(d: &'a DiffUi, base: &'a str) -> &'a str {
    d.draft.as_deref().unwrap_or(base)
}

/// An edit in a view: it becomes the draft, unless it brings the file back to what was read.
fn edited(d: &mut DiffUi, text: &Text, base: &str) -> u64 {
    let text = text.to_string();
    d.edits += 1;
    d.draft = (text != base).then_some(text);
    d.edits
}

fn json_syntax_error(text: &str) -> Option<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(text).err().map(|error| error.to_string())
}

/// A JSON file being edited shows its first syntax error above the editor.
fn json_check(ui: &mut Ui, d: &mut DiffUi, file: &str, editable: bool) {
    let json = std::path::Path::new(file).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    if !editable || !json {
        return;
    }
    let Some(draft) = &d.draft else { return };
    if d.json_check.as_ref().is_none_or(|(checked, _)| *checked != d.edits) {
        d.json_check = Some((d.edits, json_syntax_error(draft)));
    }
    if let Some((_, Some(error))) = &d.json_check {
        ui.label(egui::RichText::new(format!("JSON syntax error. {error}")).color(REMOVED));
    }
}

impl TextViews {
    fn keymap(&mut self) -> &Keymap {
        self.keymap.get_or_insert_with(Keymap::vscode)
    }

    /// Whether the editor with the keyboard focus takes this key (GitCraft's shortcut doesn't run).
    pub(in crate::app) fn takes_key(&self, key: egui::Key, mods: egui::Modifiers) -> bool {
        self.focused && (self.pending || self.keymap.as_ref().is_some_and(|keymap| keymap.handles(mods, key)))
    }

    /// Opens the editor's find widget (with replace) the next time it is shown.
    pub(in crate::app) fn find(&mut self, replace: bool) {
        self.open_find = Some(replace);
    }

    pub(in crate::app) fn find_open(&self) -> bool {
        self.file.as_ref().is_some_and(|file| file.view.find.is_open)
    }

    /// Lines removed and added in the Inline or Split comparison shown last.
    pub(in crate::app) fn counts(&self) -> Option<(usize, usize)> {
        let diff = self.diff.as_ref()?.document.diff();
        Some(diff.hunks.iter().fold((0, 0), |(removed, added), hunk| {
            (removed + hunk.old.end - hunk.old.start, added + hunk.new.end - hunk.new.start)
        }))
    }
}

/// Whether an editor shown this frame has the keyboard focus, and is in a key sequence.
fn focus(response: &egui::Response, view: &EditorView) -> (bool, bool) {
    let focused = response.has_focus();
    (focused, focused && !view.pending_chords().is_empty())
}

/// The file in one editor: read-only, or the working-folder copy being edited.
#[allow(clippy::too_many_arguments)]
pub(super) fn file_view(ui: &mut Ui, d: &mut DiffUi, file: &str, base: &str, generation: u64, editable: bool, wrap: bool, prefs: &EditorPrefs) {
    let dark = p().dark;
    let key = (generation, d.editor);
    let mut views = std::mem::take(&mut d.text);
    let stale = views.file.as_ref().is_none_or(|view| view.key != key);
    if stale {
        let text = shown(d, base);
        let (highlighting, language) = Highlighting::new(file, first_line(text), 1, prefs.syntax, dark);
        views.file = Some(FileText {
            key,
            edits: d.edits,
            state: EditorState::new(text).with_config(editing_config(prefs, !editable)).with_language(language),
            view: EditorView::default(),
            highlighting,
        });
    }
    json_check(ui, d, file, editable);
    views.keymap();
    let TextViews { file: Some(view), keymap: Some(keymap), open_find: request, focused, pending, .. } = &mut views else { unreachable!() };
    if view.edits != d.edits {
        view.state.set_text(Text::new(shown(d, base)));
        view.edits = d.edits;
    }
    view.state.config.read_only = !editable;
    view.state.config.indentation.tab_size = prefs.tab;
    Highlighting::follow_theme(&mut view.highlighting, dark);
    if let Some(replace) = request.take() {
        view.view.open_find(&view.state, replace);
    }
    let (config, theme) = (view_config(prefs, wrap), editor_theme());
    let mut editor = CodeEditor::new(&mut view.state, &mut view.view, &config, &theme, keymap).id_salt(format!("file_text_{}", d.editor)).aria_label(file);
    if let Some(styler) = view.highlighting.as_mut().and_then(|h| h.stylers.first_mut()) {
        editor = editor.styler(styler);
    }
    let response = editor.show(ui);
    (*focused, *pending) = focus(&response.response, &view.view);
    if response.outcome.text_changed() {
        view.edits = edited(d, view.state.text(), base);
    }
    d.text = views;
}

/// Where a comparison is shown: the diff panel, or File History (read-only).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum Slot {
    Diff,
    History,
}

/// What a comparison shows and how.
pub(in crate::app) struct Comparison<'a> {
    pub file: &'a str,
    pub old: &'a str,
    /// The new side as read; the draft is shown instead while editing.
    pub new: &'a str,
    pub generation: u64,
    pub editable: bool,
    pub split: bool,
    pub wrap: bool,
    pub ignore_whitespace: bool,
    /// Go to the next or the previous change this frame.
    pub step: Option<bool>,
}

/// The whole file compared, side by side or inline. While editing, the new side is the
/// working-folder copy being edited and the comparison follows each edit.
pub(in crate::app) fn comparison(ui: &mut Ui, d: &mut DiffUi, slot: Slot, cmp: Comparison<'_>, prefs: &EditorPrefs) {
    let dark = p().dark;
    let key = (cmp.generation, d.editor);
    let mut views = std::mem::take(&mut d.text);
    let side = match slot {
        Slot::Diff => &mut views.diff,
        Slot::History => &mut views.history,
    };
    if side.as_ref().is_none_or(|view| view.key != key) {
        let new = shown(d, cmp.new);
        let (highlighting, language) = Highlighting::new(cmp.file, first_line(new), 2, prefs.syntax, dark);
        let mut document = DiffDocument::new(cmp.old, new);
        document.old.language = language.clone();
        document.new.language = language;
        document.go_to_change(true);
        *side = Some(DiffText { key, edits: d.edits, document, highlighting });
    }
    let view = side.as_mut().expect("made above");
    if slot == Slot::Diff && view.edits != d.edits {
        view.document.set_texts(Text::new(cmp.old), Text::new(shown(d, cmp.new)));
        view.edits = d.edits;
    }
    let document = &mut view.document;
    document.old.config = editing_config(prefs, true);
    document.new.config = editing_config(prefs, !cmp.editable);
    if let Some(forward) = cmp.step {
        document.go_to_change(forward);
    }
    if slot == Slot::Diff
        && let Some(replace) = views.open_find.take()
    {
        document.open_find(replace);
    }
    Highlighting::follow_theme(&mut view.highlighting, dark);
    let keymap = views.keymap.get_or_insert_with(Keymap::vscode);
    let mode = if cmp.split { DiffViewMode::SideBySide } else { DiffViewMode::Inline };
    // A CRLF working copy of an LF file (core.autocrlf) is not a change on every line: the
    // editor names the line-ending change once above the diff.
    let options = DiffOptions { ignore_trim_whitespace: cmp.ignore_whitespace, ignore_line_endings: true, ..DiffOptions::default() };
    let diff_config = DiffViewConfig { mode, diff_options: options, ..DiffViewConfig::default() };
    let (config, theme) = (view_config(prefs, cmp.wrap), editor_theme());
    let mut editor = DiffEditor::new(&mut view.document, &diff_config, &config, &theme, keymap);
    if let Some([old, new]) = view.highlighting.as_mut().and_then(|h| <&mut [SyntaxHighlighter; 2]>::try_from(h.stylers.as_mut_slice()).ok()) {
        editor = editor.stylers(old, new);
    }
    let response = editor.show(ui);
    let document = &view.document;
    let old = response.old.as_ref().map_or((false, false), |old| focus(&old.response, &document.old_view));
    let new = focus(&response.new.response, &document.new_view);
    (views.focused, views.pending) = (old.0 || new.0, old.1 || new.1);
    if cmp.editable && response.new.outcome.text_changed() {
        view.edits = edited(d, view.document.new.text(), cmp.new);
    }
    d.text = views;
}

/// What the Hunk view shows: Git's diff of the file, and the actions on its hunks.
pub(in crate::app) struct Hunks<'a> {
    pub file: &'a str,
    pub old: &'a str,
    pub new: &'a str,
    /// Git's diff of `old` to `new`.
    pub lines: &'a [DiffLine],
    pub generation: u64,
    pub wrap: bool,
    pub ignore_whitespace: bool,
    pub step: Option<bool>,
    /// Labels of the actions in each hunk's header ("Stage Hunk").
    pub hunk_actions: &'a [&'a str],
    /// The label of the same action on picked lines, from the action's index and the number of
    /// lines ("Stage 2 Lines"): the editor's context menu.
    pub line_action: &'a dyn Fn(usize, usize) -> String,
}

/// An action on lines of one of Git's hunks.
pub(in crate::app) struct HunkPick {
    /// Index in `Hunks::hunk_actions`.
    pub action: usize,
    /// The hunk's index in Git's diff.
    pub hunk: usize,
    /// Lines picked, by their index in the hunk's body; `None` for every changed line.
    pub lines: Option<Vec<usize>>,
}

/// Git's diff as the patch it printed, from the parsed lines (the lines before the first hunk
/// are left out, as the patch's file headers would be).
fn patch_of(lines: &[DiffLine]) -> (String, Vec<Vec<usize>>) {
    let mut patch = String::new();
    let mut changed: Vec<Vec<usize>> = Vec::new();
    let mut body = 0;
    for line in lines {
        let sign = match line.kind {
            DiffLineKind::Hunk => {
                changed.push(Vec::new());
                body = 0;
                patch.push_str(&line.text);
                patch.push('\n');
                continue;
            }
            _ if changed.is_empty() => continue,
            DiffLineKind::Added => "+",
            DiffLineKind::Removed => "-",
            DiffLineKind::Context => " ",
            // "\ No newline at end of file", kept whole.
            _ => "",
        };
        if matches!(line.kind, DiffLineKind::Added | DiffLineKind::Removed) {
            changed.last_mut().expect("in a hunk").push(body);
        }
        patch.push_str(sign);
        patch.push_str(&line.text);
        patch.push('\n');
        body += 1;
    }
    (patch, changed)
}

/// The picked lines, if they all lie in one of Git's hunks: that hunk and their indices.
fn one_hunk(patch: &str, selection: &LineSelection) -> Option<(usize, Vec<usize>)> {
    match git_hunk_picks(patch, selection).ok()?.as_slice() {
        [pick] => Some((pick.hunk_index, pick.body_lines.clone())),
        _ => None,
    }
}

/// Git's hunks of the file, with the unchanged lines between them folded away. Each hunk's header
/// holds its actions; the lines picked in the editor (a cursor alone picks its line) get the
/// same actions from its context menu.
pub(in crate::app) fn hunks(ui: &mut Ui, d: &mut DiffUi, h: Hunks<'_>, prefs: &EditorPrefs) -> Option<HunkPick> {
    let dark = p().dark;
    let mut views = std::mem::take(&mut d.text);
    if views.hunks.as_ref().is_none_or(|view| view.editor != d.editor) {
        let (highlighting, language) = Highlighting::new(h.file, first_line(h.new), 2, prefs.syntax, dark);
        let mut document = DiffDocument::new("", "");
        document.old.language = language.clone();
        document.new.language = language;
        views.hunks = Some(HunkText { editor: d.editor, generation: u64::MAX, patch: String::new(), changed: Vec::new(), from_git: false, document, highlighting });
    }
    let view = views.hunks.as_mut().expect("made above");
    let options = DiffOptions { ignore_trim_whitespace: h.ignore_whitespace, ..DiffOptions::default() };
    if view.generation != h.generation {
        let first = view.generation == u64::MAX;
        (view.patch, view.changed) = patch_of(h.lines);
        let (old, new) = (Text::new(h.old), Text::new(h.new));
        let diff = unified_diff(&view.patch, &old, &new, &options);
        view.document.set_texts(old, new);
        // Texts that don't match Git's diff (a file changed since, or decoded differently) are
        // compared by the editor, without actions.
        view.from_git = diff.is_ok();
        if let Ok(diff) = diff {
            view.document.set_diff(diff);
        }
        view.generation = h.generation;
        if first {
            view.document.go_to_change(true);
        }
    }
    let document = &mut view.document;
    document.old.config = editing_config(prefs, true);
    document.new.config = editing_config(prefs, true);
    if let Some(forward) = h.step {
        document.go_to_change(forward);
    }
    if let Some(replace) = views.open_find.take() {
        document.open_find(replace);
    }
    Highlighting::follow_theme(&mut view.highlighting, dark);
    let keymap = views.keymap.get_or_insert_with(Keymap::vscode);
    let collapse = Some(CollapseOptions::default());
    let diff_config = DiffViewConfig { mode: DiffViewMode::Inline, collapse_unchanged: collapse, diff_options: options, ..DiffViewConfig::default() };
    let (config, theme) = (view_config(prefs, h.wrap), editor_theme());
    let actions = if view.from_git { h.hunk_actions } else { &[] };
    let mut editor = DiffEditor::new(&mut view.document, &diff_config, &config, &theme, keymap).hunk_actions(actions);
    if let Some([old, new]) = view.highlighting.as_mut().and_then(|h| <&mut [SyntaxHighlighter; 2]>::try_from(h.stylers.as_mut_slice()).ok()) {
        editor = editor.stylers(old, new);
    }
    let response = editor.show(ui);
    (views.focused, views.pending) = focus(&response.new.response, &view.document.new_view);
    let mut pick = response.hunk_action.and_then(|action| {
        let selection = LineSelection::hunk(view.document.diff(), action.hunk_index);
        let (hunk, lines) = one_hunk(&view.patch, &selection)?;
        let whole = view.changed.get(hunk).is_some_and(|changed| *changed == lines);
        Some(HunkPick { action: action.action_index, hunk, lines: (!whole).then_some(lines) })
    });
    if !actions.is_empty() {
        response.new.response.context_menu(|ui| {
            let picked = one_hunk(&view.patch, &view.document.selected_lines());
            if picked.is_none() {
                ui.label("Pick changed lines of one hunk");
            }
            let count = picked.as_ref().map_or(0, |(_, lines)| lines.len());
            for action in 0..actions.len() {
                if ui.add_enabled(picked.is_some(), egui::Button::new((h.line_action)(action, count))).clicked() {
                    pick = picked.clone().map(|(hunk, lines)| HunkPick { action, hunk, lines: Some(lines) });
                    ui.close();
                }
            }
        });
    }
    d.text = views;
    pick
}

#[cfg(test)]
#[test]
fn headless_hunk_picks_number_lines_as_git_prints_them() {
    let old = "a\nb\nc\nd\ne\nf\ng\n";
    let new = "a\nB\nc\nd\ne\nF\nG\n";
    let patch = "@@ -1,7 +1,7 @@\n a\n-b\n+B\n c\n d\n e\n-f\n-g\n+F\n+G\n";
    let lines = gitcraft_core::git::parse_diff(patch);
    let (rebuilt, changed) = patch_of(&lines);
    assert_eq!(rebuilt, patch);
    assert_eq!(changed, vec![vec![1, 2, 6, 7, 8, 9]]);
    let diff = unified_diff(&rebuilt, &Text::new(old), &Text::new(new), &DiffOptions::default()).unwrap();
    assert_eq!(diff.hunks.len(), 2, "each run of changes is a hunk of its own");
    assert_eq!(one_hunk(&rebuilt, &LineSelection::hunk(&diff, 1)), Some((0, vec![6, 7, 8, 9])));
    assert_eq!(one_hunk(&rebuilt, &LineSelection::all(&diff)), Some((0, vec![1, 2, 6, 7, 8, 9])));
}

#[cfg(test)]
#[test]
fn headless_json_diagnostics_report_syntax_errors() {
    assert!(json_syntax_error("{\"value\":[1, true, null]}").is_none());
    assert!(json_syntax_error("{\n\"value\": [1,]\n}").unwrap().contains("line 2"));
    assert!(json_syntax_error("{} {}").is_some());
}

#[cfg(test)]
#[test]
fn headless_file_edits_become_the_draft_and_undo_back_to_none() {
    let mut d = DiffUi { editing: true, editor: 7, ..Default::default() };
    let base = "fn main() {}\n";
    let prefs = EditorPrefs { font: FontId::monospace(12.0), tab: 4, crlf: false, syntax: true, numbers: true };
    let ctx = egui::Context::default();
    let run = |d: &mut DiffUi, events: Vec<egui::Event>| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let input = egui::RawInput { events, screen_rect: Some(screen), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| file_view(ui, d, "main.rs", base, 1, true, false, &prefs));
        output.textures_delta.clear();
    };
    let at = egui::pos2(400.0, 10.0);
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    run(&mut d, vec![egui::Event::PointerMoved(at)]);
    run(&mut d, vec![button(true)]);
    run(&mut d, vec![button(false)]);
    run(&mut d, vec![egui::Event::Text("x".into())]);
    assert_eq!(d.draft.as_deref(), Some("fn main() {}x\n"));
    assert_eq!(d.edits, 1);
    let undo = egui::Event::Key { key: egui::Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
    run(&mut d, vec![undo]);
    assert_eq!(d.draft, None, "undoing back to the file as read leaves nothing to save");
}
