//! The interface font, Open Sans (SIL Open Font License 1.1, see `assets/fonts/LICENSE-OpenSans`),
//! in its regular, semibold and bold weights. DejaVu Sans fills in the symbols and scripts Open
//! Sans lacks (arrows, check marks, other alphabets in file names), and DejaVu Sans Mono draws
//! code (see `assets/fonts/LICENSE-DejaVu`).

use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use egui::{Context, FontData, FontDefinitions, FontFamily, FontId};
use std::sync::{Arc, OnceLock};

const SEMIBOLD: &str = "semibold";
const BOLD: &str = "bold";
const EMOJI_FACES: [&str; 2] = ["NotoEmoji-Regular", "emoji-icon-font"];
#[cfg(windows)]
const WINDOWS_EMOJI: &str = "GitCraft Windows Emoji";
#[cfg(windows)]
const EMOJI_FAMILY: &str = "editor-emoji";
const MONO_BYTES: &[u8] = include_bytes!("../../assets/fonts/DejaVuSansMono.ttf");

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let fallbacks = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for (name, bytes) in [
        (
            "OpenSans-Regular",
            &include_bytes!("../../assets/fonts/OpenSans-Regular.ttf")[..],
        ),
        (
            "OpenSans-SemiBold",
            &include_bytes!("../../assets/fonts/OpenSans-SemiBold.ttf")[..],
        ),
        (
            "OpenSans-Bold",
            &include_bytes!("../../assets/fonts/OpenSans-Bold.ttf")[..],
        ),
        (
            "DejaVuSans",
            &include_bytes!("../../assets/fonts/DejaVuSans.ttf")[..],
        ),
        ("DejaVuSansMono", MONO_BYTES),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.insert(0, "OpenSans-Regular".to_owned());
    proportional.insert(1, "DejaVuSans".to_owned());
    let mono = fonts.families.entry(FontFamily::Monospace).or_default();
    mono.insert(0, "DejaVuSansMono".to_owned());
    mono.push("DejaVuSans".to_owned());
    for (family, font) in [(SEMIBOLD, "OpenSans-SemiBold"), (BOLD, "OpenSans-Bold")] {
        let mut list = vec![font.to_owned(), "DejaVuSans".to_owned()];
        list.extend(fallbacks.iter().cloned());
        fonts.families.insert(FontFamily::Name(family.into()), list);
    }
    #[cfg(windows)]
    fonts.families.insert(
        FontFamily::Name(EMOJI_FAMILY.into()),
        EMOJI_FACES.into_iter().map(str::to_owned).collect(),
    );
    let families: Vec<_> = fonts.families.keys().cloned().collect();
    ctx.set_fonts(fonts);
    #[cfg(windows)]
    load_windows_emoji(ctx, families.clone());
    load_cjk_fallbacks(ctx, families);
}

fn load_cjk_fallbacks(ctx: &Context, families: Vec<FontFamily>) {
    static FACES: OnceLock<Vec<(&str, FontData)>> = OnceLock::new();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let faces = FACES.get_or_init(|| {
            let mut db = fontdb::Database::new();
            db.load_system_fonts();
            [
                ["Noto Sans CJK JP", "Yu Gothic", "Hiragino Sans", "Meiryo"],
                ["Noto Sans CJK SC", "Microsoft YaHei", "PingFang SC", "SimHei"],
                ["Noto Sans CJK TC", "Microsoft JhengHei", "PingFang TC", "Heiti TC"],
                ["Noto Sans CJK KR", "Malgun Gothic", "Apple SD Gothic Neo", "NanumGothic"],
            ].into_iter().filter_map(|names| names.into_iter().find_map(|name| regular_face(&db, name).map(|font| (name, font)))).collect()
        });
        for (name, data) in faces {
            let target = families.iter().filter(|family| match family {
                FontFamily::Name(name) => matches!(name.as_ref(), SEMIBOLD | BOLD),
                _ => true,
            }).cloned().map(|family| InsertFontFamily { family, priority: FontPriority::Lowest }).collect();
            ctx.add_font(FontInsert::new(*name, data.clone(), target));
        }
        if !faces.is_empty() {
            ctx.request_repaint();
        }
    });
}

#[cfg(windows)]
fn windows_emoji_face() -> Option<FontData> {
    static WINDOWS_FACE: OnceLock<Option<FontData>> = OnceLock::new();
    WINDOWS_FACE
        .get_or_init(|| {
            let root = std::env::var_os("SystemRoot")?;
            let path = std::path::PathBuf::from(root)
                .join("Fonts")
                .join("seguiemj.ttf");
            let bytes = std::fs::read(path).ok()?;
            Some(FontData::from_blob(Arc::new(bytes), 0))
        })
        .clone()
}

#[cfg(windows)]
fn load_windows_emoji(ctx: &Context, families: Vec<FontFamily>) {
    // The system font stays on the machine. Use the bundled faces if it is unavailable.
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Some(data) = windows_emoji_face() else {
            return;
        };
        ctx.add_font(FontInsert::new(
            WINDOWS_EMOJI,
            data,
            families
                .into_iter()
                .map(|family| {
                    let priority = if family == FontFamily::Name(EMOJI_FAMILY.into()) {
                        FontPriority::Highest
                    } else {
                        FontPriority::Lowest
                    };
                    InsertFontFamily { family, priority }
                })
                .collect(),
        ));
        ctx.request_repaint();
    });
}

/// Resolve an explicit font preference without scanning the system's fonts on the UI thread.
/// The bundled mono font covers initial frames and machines without the selected family.
pub fn preferred(ctx: &Context, name: &str, size: f32) -> FontId {
    if name.is_empty() {
        return FontId::monospace(size);
    }
    let key = format!("system:{name}");
    let family = FontFamily::Name(key.clone().into());
    if ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family)) {
        return FontId::new(size, family);
    }

    let request = egui::Id::NULL.with(("system_font", name));
    let started = ctx.data_mut(|data| {
        let started = data.get_temp::<bool>(request).unwrap_or_default();
        if !started {
            data.insert_temp(request, true);
        }
        started
    });
    if !started {
        let ctx = ctx.clone();
        let name = name.to_owned();
        std::thread::spawn(move || {
            static SYSTEM: OnceLock<fontdb::Database> = OnceLock::new();
            let db = SYSTEM.get_or_init(|| {
                let mut db = fontdb::Database::new();
                db.load_system_fonts();
                db
            });
            if let Some(data) = regular_face(db, &name) {
                ctx.add_font(FontInsert::new(
                    &key,
                    data,
                    vec![InsertFontFamily {
                        family: family.clone(),
                        priority: FontPriority::Highest,
                    }],
                ));
                ctx.add_font(FontInsert::new(
                    &format!("{key}:fallback"),
                    FontData::from_static(MONO_BYTES),
                    vec![InsertFontFamily {
                        family: family.clone(),
                        priority: FontPriority::Lowest,
                    }],
                ));
                let emoji = ctx.fonts(|fonts| {
                    EMOJI_FACES
                        .iter()
                        .filter_map(|face| {
                            fonts
                                .definitions()
                                .font_data
                                .get(*face)
                                .map(|data| (*face, data.clone()))
                        })
                        .collect::<Vec<_>>()
                });
                for (face, data) in emoji {
                    ctx.add_font(FontInsert::new(
                        &format!("{key}:{face}"),
                        (*data).clone(),
                        vec![InsertFontFamily {
                            family: family.clone(),
                            priority: FontPriority::Lowest,
                        }],
                    ));
                }
                #[cfg(windows)]
                if let Some(data) = windows_emoji_face() {
                    ctx.add_font(FontInsert::new(
                        &format!("{key}:{WINDOWS_EMOJI}"),
                        data,
                        vec![InsertFontFamily {
                            family,
                            priority: FontPriority::Lowest,
                        }],
                    ));
                }
                ctx.request_repaint();
            }
        });
    }
    FontId::monospace(size)
}

fn regular_face(db: &fontdb::Database, name: &str) -> Option<FontData> {
    let face = db.query(&fontdb::Query {
        families: &[fontdb::Family::Name(name)],
        ..Default::default()
    })?;
    db.with_face_data(face, |bytes, index| {
        FontData::from_blob(Arc::new(bytes.to_vec()), index)
    })
}

#[cfg(test)]
#[test]
fn headless_font_preference_uses_the_requested_family() {
    let mut db = fontdb::Database::new();
    db.load_font_data(MONO_BYTES.to_vec());
    let face = regular_face(&db, "DejaVu Sans Mono").expect("Bundled font by family name");
    assert_eq!(face.bytes(), MONO_BYTES);
    assert!(regular_face(&db, "Unavailable Family").is_none());
}

#[cfg(test)]
#[test]
fn headless_editor_fonts_cover_common_emoji() {
    let ctx = Context::default();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        install(ui.ctx());
        let font = FontId::monospace(12.0);
        assert!(ui.fonts_mut(|fonts| fonts.has_glyphs(&font, "😀👩💻🍕🌈")));
    });
    output.textures_delta.clear();
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}
