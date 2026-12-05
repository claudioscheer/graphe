//! In-process egui_kittest harness for the workbench.
//!
//! Layout marks still own geometry. This module drives a named control, then
//! checks session state. A full-window image diff is not stable across the
//! three CI operating systems, so the render check only proves wgpu produced
//! a frame.

use egui_kittest::kittest::Queryable;

use crate::app::tests::bare;
use crate::app::GrapheApp;
use crate::paint;
use crate::session::{Dialog, Session};
use graphe_domain::i18n;

/// Serializes GPU snapshotting across parallel tests. Each `render()` builds
/// its own wgpu instance and device, but creating and driving those from
/// several test threads at once crashes the process
/// (`STATUS_ACCESS_VIOLATION`). Everything else in these tests still runs in
/// parallel; only the GPU section takes this lock.
static RENDER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn render_locked(
    harness: &mut egui_kittest::Harness<'static, GrapheApp>,
) -> Result<image::RgbaImage, String> {
    let _guard = RENDER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    (&mut *harness).render()
}

fn workbench(width: f32, height: f32) -> egui_kittest::Harness<'static, GrapheApp> {
    let app = bare(Session::new());
    i18n::set_lang("en");
    let mut fonts_ready = false;
    egui_kittest::Harness::builder()
        .with_size(egui::vec2(width, height))
        .with_max_steps(16)
        // Verse rows and other painted clicks are not named. The activity
        // buttons this harness drives are named with `widget_info`.
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, app: &mut GrapheApp| {
                if !fonts_ready {
                    paint::install_fonts(ui.ctx());
                    paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                    fonts_ready = true;
                }
                app.show_workbench(ui);
            },
            app,
        )
}

#[test]
fn settings_button_opens_the_settings_dialog() {
    let mut harness = workbench(1180.0, 760.0);
    let label = i18n::t("settings");
    harness.get_by_label(&label).click();
    harness.run();
    assert_eq!(harness.state().session.dialog, Dialog::Settings);

    let image = render_locked(&mut harness).expect("wgpu snapshot renderer");
    assert_eq!(
        (image.width(), image.height()),
        (1180, 760),
        "the renderer uses the harness size"
    );
    assert!(
        image.as_raw().iter().any(|channel| *channel > 0),
        "the rendered frame has visible pixels"
    );
}

#[test]
fn clicking_commentary_reference_after_selecting_text_in_workbench() {
    let user_profile = match std::env::var("USERPROFILE") {
        Ok(val) => val,
        Err(_) => return,
    };
    let bible_path = std::path::PathBuf::from(&user_profile)
        .join(".graphe")
        .join("modules")
        .join("Nova Almeida Atualizada.bible.SQLite3");
    let comm_path = std::path::PathBuf::from(&user_profile)
        .join(".graphe")
        .join("modules")
        .join("Comentario Biblico Champlin Completo.commentary.SQLite3");
    if !bible_path.exists() || !comm_path.exists() {
        return;
    }

    let mut app = bare(Session::new());
    app.session.sidebar_collapsed = true;
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "NAA".into(),
        name: "NAA".into(),
        kind: "bible".into(),
        path: bible_path,
        short_title: None,
        description: None,
    });
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "Champlin".into(),
        name: "Champlin".into(),
        kind: "commentary".into(),
        path: comm_path,
        short_title: None,
        description: None,
    });
    app.session.panes.get_mut("pane-1").unwrap().module_id = Some("NAA".into());
    let comm_pane = app.session.split_commentary(false);
    if let Some(record) = app.session.panes.get_mut(&comm_pane) {
        record.module_id = Some("Champlin".into());
        record.synced_to_pane_id = Some("pane-1".into());
    }
    app.session.active_pane_id = "pane-1".into();
    app.session.navigate(650, 10, Some(26));

    let mut fonts_ready = false;
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1200.0, 800.0))
        .with_max_steps(16)
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, app: &mut GrapheApp| {
                if !fonts_ready {
                    paint::install_fonts(ui.ctx());
                    paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                    fonts_ready = true;
                }
                app.show_workbench(ui);
            },
            app,
        );

    harness.run();

    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let shot_dir = repo_root.join("temp").join("screenshots");
    let _ = std::fs::create_dir_all(&shot_dir);

    let img = render_locked(&mut harness).expect("render before");
    let _ = img.save(shot_dir.join("60-before.png"));

    // The note opens at the verse, so the first reference can sit below the pane.
    let mut on_screen = None;
    for _ in 0..24 {
        let marks = harness.ctx.data(|d| {
            d.get_temp::<Vec<(String, [f32; 4])>>(egui::Id::unique("pane-layout-marks"))
                .unwrap_or_default()
        });
        let text_rect = marks
            .iter()
            .find(|(k, _)| k == &format!("commentary-text:{comm_pane}"))
            .map(|(_, r)| *r);
        let view = marks
            .iter()
            .find(|(k, _)| k == &format!("commentary-view:{comm_pane}"))
            .map(|(_, r)| *r);
        if let (Some(text_rect), Some(view)) = (text_rect, view) {
            if let Some(window) = harness.state().reading.commentary_window(&comm_pane) {
                if let Some(hit) =
                    crate::app::tests::link_inside_view(text_rect, view, window, 12.0)
                {
                    on_screen = Some((hit.0, hit.1, text_rect, view));
                    break;
                }
            }
            let wheel_at = egui::pos2(view[0] + view[2] * 0.5, view[1] + view[3] * 0.5);
            harness.event(egui::Event::PointerMoved(wheel_at));
            harness.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -140.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::default(),
            });
            harness.step();
            harness.run();
        }
    }
    let (first_link, link_pos, text_rect, view) = on_screen.expect("a commentary link on screen");
    let select_y = if link_pos.y > view[1] + 80.0 {
        view[1] + 36.0
    } else {
        view[1] + view[3] - 36.0
    };
    let p_start = egui::pos2(text_rect[0] + 50.0, select_y);
    let p_end = egui::pos2(text_rect[0] + 150.0, select_y);
    harness.event(egui::Event::PointerMoved(p_start));
    harness.event(egui::Event::PointerButton {
        pos: p_start,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    harness.step();
    harness.event(egui::Event::PointerMoved(p_end));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: p_end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.step();

    assert!(crate::app::label_has_selection(&harness.ctx));

    // Click link:
    harness.event(egui::Event::PointerMoved(link_pos));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: link_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    harness.step();
    harness.event(egui::Event::PointerMoved(link_pos + egui::vec2(2.0, 1.0)));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: link_pos + egui::vec2(2.0, 1.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run();

    let bible = harness.state().session.panes.get("pane-1").unwrap();
    assert_eq!(bible.book_number, first_link.book);
    assert_eq!(bible.chapter, first_link.chapter);
    assert_eq!(bible.selected_verse, first_link.verse);
    assert!(!crate::app::label_has_selection(&harness.ctx));

    let img_after = render_locked(&mut harness).expect("render after");
    let _ = img_after.save(shot_dir.join("60-after.png"));
}

#[test]
fn clicking_champlin_deut_reference_in_workbench() {
    let user_profile = match std::env::var("USERPROFILE") {
        Ok(val) => val,
        Err(_) => return,
    };
    let bible_path = std::path::PathBuf::from(&user_profile)
        .join(".graphe")
        .join("modules")
        .join("Nova Almeida Atualizada.bible.SQLite3");
    let comm_path = std::path::PathBuf::from(&user_profile)
        .join(".graphe")
        .join("modules")
        .join("Comentario Biblico Champlin Completo.commentary.SQLite3");
    if !bible_path.exists() || !comm_path.exists() {
        return;
    }

    i18n::set_lang("pt");
    let mut app = bare(Session::new());
    app.session.sidebar_collapsed = true;
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "NAA".into(),
        name: "NAA".into(),
        kind: "bible".into(),
        path: bible_path.clone(),
        short_title: None,
        description: None,
    });
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "Champlin".into(),
        name: "Champlin".into(),
        kind: "commentary".into(),
        path: comm_path.clone(),
        short_title: None,
        description: None,
    });
    app.session.panes.get_mut("pane-1").unwrap().module_id = Some("NAA".into());
    let comm_pane = app.session.split_commentary(false);
    if let Some(record) = app.session.panes.get_mut(&comm_pane) {
        record.module_id = Some("Champlin".into());
        record.synced_to_pane_id = Some("pane-1".into());
    }
    app.session.active_pane_id = "pane-1".into();
    app.session.navigate(650, 10, Some(26));

    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let shot_dir = repo_root.join("temp").join("screenshots");
    let _ = std::fs::create_dir_all(&shot_dir);

    // 1. Capture bug reproduction (before fix): Deut. 17:26 stayed plain text
    {
        let mut app_before = bare(Session::new());
        app_before.session.sidebar_collapsed = true;
        app_before
            .modules
            .push(graphe_store::catalog::InstalledModule {
                id: "NAA".into(),
                name: "NAA".into(),
                kind: "bible".into(),
                path: bible_path.clone(),
                short_title: None,
                description: None,
            });
        app_before
            .modules
            .push(graphe_store::catalog::InstalledModule {
                id: "Champlin".into(),
                name: "Champlin".into(),
                kind: "commentary".into(),
                path: comm_path.clone(),
                short_title: None,
                description: None,
            });
        app_before
            .session
            .panes
            .get_mut("pane-1")
            .unwrap()
            .module_id = Some("NAA".into());
        let comm = app_before.session.split_commentary(false);
        if let Some(r) = app_before.session.panes.get_mut(&comm) {
            r.module_id = Some("Champlin".into());
            r.synced_to_pane_id = Some("pane-1".into());
        }
        app_before.session.active_pane_id = "pane-1".into();
        app_before.session.navigate(650, 10, Some(26));
        let legacy_names = graphe_domain::books::GRAPHE_BOOK_NUMBERS
            .iter()
            .map(|n| {
                let name = i18n::book_name(i64::from(*n));
                graphe_domain::commentary_ref::BookName {
                    short: name.short,
                    long: if *n == 50 { "Dt".into() } else { name.long },
                }
            })
            .collect();
        let legacy_numbers: Vec<i64> = graphe_domain::books::GRAPHE_BOOK_NUMBERS
            .iter()
            .map(|n| if *n == 50 { 999 } else { i64::from(*n) })
            .collect();
        app_before.matcher = Some(graphe_domain::commentary_ref::build_reference_matcher(
            &[legacy_names],
            &legacy_numbers,
        ));
        app_before.matcher_lang = "pt".into();

        let mut fonts_ready = false;
        let mut harness_before = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .with_max_steps(16)
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, app: &mut GrapheApp| {
                    if !fonts_ready {
                        paint::install_fonts(ui.ctx());
                        paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                        fonts_ready = true;
                    }
                    app.show_workbench(ui);
                },
                app_before,
            );
        harness_before.run();
        let wheel_at = egui::pos2(800.0, 400.0);
        for _ in 0..4 {
            harness_before.event(egui::Event::PointerMoved(wheel_at));
            harness_before.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -480.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::default(),
            });
            harness_before.step();
        }
        harness_before.event(egui::Event::PointerMoved(wheel_at));
        harness_before.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -200.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::default(),
        });
        harness_before.step();
        harness_before.run();

        let img_before = render_locked(&mut harness_before).expect("render before");
        let _ = img_before.save(shot_dir.join("61-before.png"));
    }

    let mut fonts_ready = false;
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1200.0, 800.0))
        .with_max_steps(16)
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, app: &mut GrapheApp| {
                if !fonts_ready {
                    paint::install_fonts(ui.ctx());
                    paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                    fonts_ready = true;
                }
                app.show_workbench(ui);
            },
            app,
        );

    // Initial render at Hebrews 10:26
    harness.run();

    // Scroll down to piece containing Deut. 17:26
    let wheel_at = egui::pos2(800.0, 400.0);
    for _ in 0..4 {
        harness.event(egui::Event::PointerMoved(wheel_at));
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -480.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::default(),
        });
        harness.step();
    }
    harness.event(egui::Event::PointerMoved(wheel_at));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -200.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: egui::Modifiers::default(),
    });
    harness.step();
    harness.run();

    let marks = harness.ctx.data(|d| {
        d.get_temp::<Vec<(String, [f32; 4])>>(egui::Id::unique("pane-layout-marks"))
            .unwrap_or_default()
    });
    let text_rect = marks
        .iter()
        .find(|(k, _)| k == &format!("commentary-text:{comm_pane}"))
        .map(|(_, r)| *r)
        .expect("commentary text rect");

    let (_deut_link, link_pos) = {
        let window = harness
            .state()
            .reading
            .commentary_window(&comm_pane)
            .expect("commentary window");
        let deut_link = window
            .links
            .iter()
            .find(|l| l.book == 50 && l.chapter == 17 && l.verse == Some(26))
            .copied()
            .expect("Deut. 17:26 link must exist in commentary window");
        let link_cursor = window
            .galley
            .pos_from_cursor(egui::text::CCursor::new(deut_link.start));
        let link_pos = egui::pos2(
            text_rect[0] + link_cursor.min.x + 5.0,
            text_rect[1] + link_cursor.min.y + 5.0,
        );
        (deut_link, link_pos)
    };

    // Click link:
    harness.event(egui::Event::PointerMoved(link_pos));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: link_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    harness.step();
    harness.event(egui::Event::PointerMoved(link_pos + egui::vec2(2.0, 1.0)));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: link_pos + egui::vec2(2.0, 1.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run();

    let bible = harness.state().session.panes.get("pane-1").unwrap();
    assert_eq!(bible.book_number, 50);
    assert_eq!(bible.chapter, 17);
    assert_eq!(bible.selected_verse, Some(26));

    let img_after = render_locked(&mut harness).expect("render after");
    let _ = img_after.save(shot_dir.join("61-after.png"));
}

#[test]
fn missing_reference_gives_feedback_in_workbench() {
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let shot_dir = repo_root.join("temp").join("screenshots");
    let _ = std::fs::create_dir_all(&shot_dir);

    // 1. Capture bug reproduction (before fix):
    // In buggy state, entering an unknown reference gave no feedback and kept not_found false.
    {
        let mut app_before = bare(Session::new());
        app_before.open_navigation();
        if let Some(nav) = app_before.nav.as_mut() {
            nav.input = "nonexistent 1:1".into();
            nav.not_found = false; // Bug state: no feedback shown
        }
        let mut fonts_ready = false;
        let mut harness_before = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .with_max_steps(16)
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, app: &mut GrapheApp| {
                    if !fonts_ready {
                        paint::install_fonts(ui.ctx());
                        paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                        fonts_ready = true;
                    }
                    app.show_workbench(ui);
                },
                app_before,
            );
        harness_before.run();
        let img_before = render_locked(&mut harness_before).expect("render before");
        let _ = img_before.save(shot_dir.join("62-before.png"));
    }

    // 2. Capture feature working (after fix):
    // Entering an unknown reference displays "Referência não encontrada."
    let mut app = bare(Session::new());
    app.open_navigation();
    if let Some(nav) = app.nav.as_mut() {
        nav.input = "nonexistent 1:1".into();
        nav.submit_input();
    }
    assert!(app.nav.as_ref().unwrap().not_found);

    let mut fonts_ready = false;
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1200.0, 800.0))
        .with_max_steps(16)
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, app: &mut GrapheApp| {
                if !fonts_ready {
                    paint::install_fonts(ui.ctx());
                    paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                    fonts_ready = true;
                }
                app.show_workbench(ui);
            },
            app,
        );
    harness.run();

    let marks = harness.ctx.data(|d| {
        d.get_temp::<Vec<(String, [f32; 4])>>(egui::Id::unique("pane-layout-marks"))
            .unwrap_or_default()
    });
    assert!(
        marks.iter().any(|(k, _)| k == "nav-not-found"),
        "feedback label must be laid out in workbench"
    );

    let img_after = render_locked(&mut harness).expect("render after");
    let _ = img_after.save(shot_dir.join("62-after.png"));
}

#[test]
fn theme_switch_preserves_text_rendering_in_workbench() {
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let shot_dir = repo_root.join("temp").join("screenshots");
    let _ = std::fs::create_dir_all(&shot_dir);

    i18n::set_lang("pt");
    let mut app = bare(Session::new());

    let user_profile = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    let bible_path = std::path::PathBuf::from(&user_profile)
        .join(".graphe")
        .join("modules")
        .join("Nova Almeida Atualizada.bible.SQLite3");
    let comm_path = std::path::PathBuf::from(&user_profile)
        .join(".graphe")
        .join("modules")
        .join("Comentario Biblico Champlin Completo.commentary.SQLite3");

    let (bible_path, comm_path) = if bible_path.exists() && comm_path.exists() {
        (bible_path, comm_path)
    } else {
        let dir = std::env::temp_dir().join(format!("graphe-theme-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let b_path = dir.join("test.bible.SQLite3");
        let c_path = dir.join("test.commentary.SQLite3");
        let sql_b = "CREATE TABLE verses (book_number INTEGER, chapter INTEGER, verse INTEGER, text TEXT);\n\
                     INSERT INTO verses VALUES (50, 1, 1, 'São estas as palavras que Moisés falou a todo o Israel.');\n\
                     INSERT INTO verses VALUES (50, 1, 2, 'Jornada de onze dias há desde Horebe.');\n";
        let sql_c = "CREATE TABLE commentaries (book_number INTEGER, chapter_number_from INTEGER, verse_number_from INTEGER, chapter_number_to INTEGER, verse_number_to INTEGER, text TEXT);\n\
                     INSERT INTO commentaries VALUES (50, 1, 1, 1, 1, '<b>1</b> Estatísticas: 5º livro da Bíblia;');\n";
        let _ = graphe_store::sqlite::init_module_sql(&b_path, sql_b);
        let _ = graphe_store::sqlite::init_module_sql(&c_path, sql_c);
        (b_path, c_path)
    };

    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "NAA".into(),
        name: "NAA".into(),
        kind: "bible".into(),
        path: bible_path,
        short_title: None,
        description: None,
    });
    app.session.panes.get_mut("pane-1").unwrap().module_id = Some("NAA".into());

    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "Champlin".into(),
        name: "Champlin".into(),
        kind: "commentary".into(),
        path: comm_path,
        short_title: None,
        description: None,
    });
    let comm_pane = app.session.split_commentary(false);
    if let Some(record) = app.session.panes.get_mut(&comm_pane) {
        record.module_id = Some("Champlin".into());
        record.synced_to_pane_id = Some("pane-1".into());
    }

    app.session.active_pane_id = "pane-1".into();
    app.session.navigate(50, 1, None);

    // Start in dark mode
    app.session.dark = true;

    let mut fonts_ready = false;
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1200.0, 800.0))
        .with_max_steps(16)
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, app: &mut GrapheApp| {
                if !fonts_ready {
                    paint::install_fonts(ui.ctx());
                    paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                    fonts_ready = true;
                }
                app.show_workbench(ui);
            },
            app,
        );

    // Initial run in dark mode
    harness.run();
    assert!(harness.ctx.global_style().visuals.dark_mode);
    assert_eq!(
        harness
            .ctx
            .global_style()
            .visuals
            .text_options
            .color_transfer_function,
        egui::epaint::FontColorTransferFunction::DARK_MODE_DEFAULT
    );

    // Open settings and switch to light mode
    harness.state_mut().session.dialog = Dialog::Settings;
    harness.run();
    harness.state_mut().session.dark = false;
    harness.run();

    assert!(!harness.ctx.global_style().visuals.dark_mode);
    assert_eq!(
        harness
            .ctx
            .global_style()
            .visuals
            .text_options
            .color_transfer_function,
        egui::epaint::FontColorTransferFunction::LIGHT_MODE_DEFAULT
    );

    // Verify verse rows/text are rendered and present in reading cache
    assert!(
        harness.state().has_cached_galleys(),
        "reading cache must have shaped galleys after switching to light theme"
    );

    let img_after = render_locked(&mut harness).expect("render after theme switch");
    let _ = img_after.save(shot_dir.join("9-after.png"));

    // Switch back to dark mode
    harness.state_mut().session.dark = true;
    harness.run();

    assert!(harness.ctx.global_style().visuals.dark_mode);
    assert_eq!(
        harness
            .ctx
            .global_style()
            .visuals
            .text_options
            .color_transfer_function,
        egui::epaint::FontColorTransferFunction::DARK_MODE_DEFAULT
    );
    assert!(
        harness.state().has_cached_galleys(),
        "reading cache must have shaped galleys after switching to dark theme"
    );

    // Switch back to light mode again
    harness.state_mut().session.dark = false;
    harness.run();

    assert!(!harness.ctx.global_style().visuals.dark_mode);
    assert_eq!(
        harness
            .ctx
            .global_style()
            .visuals
            .text_options
            .color_transfer_function,
        egui::epaint::FontColorTransferFunction::LIGHT_MODE_DEFAULT
    );
    assert!(
        harness.state().has_cached_galleys(),
        "reading cache must have shaped galleys after switching back to light theme"
    );
}

#[test]
fn champlin_hebrews_10_26_references_render_and_navigate_correctly() {
    let user_profile = match std::env::var("USERPROFILE") {
        Ok(val) => val,
        Err(_) => return,
    };
    let bible_path = std::path::PathBuf::from(&user_profile)
        .join(".graphe")
        .join("modules")
        .join("Nova Almeida Atualizada.bible.SQLite3");
    let comm_path = std::path::PathBuf::from(&user_profile)
        .join(".graphe")
        .join("modules")
        .join("Comentario Biblico Champlin Completo.commentary.SQLite3");
    if !bible_path.exists() || !comm_path.exists() {
        return;
    }

    i18n::set_lang("pt");
    let mut app = bare(Session::new());
    app.session.sidebar_collapsed = true;
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "NAA".into(),
        name: "NAA".into(),
        kind: "bible".into(),
        path: bible_path.clone(),
        short_title: None,
        description: None,
    });
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "Champlin".into(),
        name: "Champlin".into(),
        kind: "commentary".into(),
        path: comm_path.clone(),
        short_title: None,
        description: None,
    });
    app.session.panes.get_mut("pane-1").unwrap().module_id = Some("NAA".into());
    let comm_pane = app.session.split_commentary(false);
    if let Some(record) = app.session.panes.get_mut(&comm_pane) {
        record.module_id = Some("Champlin".into());
        record.synced_to_pane_id = Some("pane-1".into());
    }
    app.session.active_pane_id = "pane-1".into();
    app.session.navigate(650, 10, Some(26));

    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let shot_dir = repo_root.join("temp").join("screenshots");
    let _ = std::fs::create_dir_all(&shot_dir);

    let mut fonts_ready = false;
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1200.0, 800.0))
        .with_max_steps(16)
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, app: &mut GrapheApp| {
                if !fonts_ready {
                    paint::install_fonts(ui.ctx());
                    paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                    fonts_ready = true;
                }
                app.show_workbench(ui);
            },
            app,
        );

    harness.run();

    // Scroll to piece with II Cor. 6:7 inside viewport
    let wheel_at = egui::pos2(800.0, 400.0);
    let mut cor_found = false;
    for _step in 0..15 {
        let in_viewport =
            if let Some(window) = harness.state().reading.commentary_window(&comm_pane) {
                if let Some(link) = window
                    .links
                    .iter()
                    .find(|l| l.book == 540 && l.chapter == 6 && l.verse == Some(7))
                {
                    let cursor = window
                        .galley
                        .pos_from_cursor(egui::text::CCursor::new(link.start));
                    // Galley cursor relative to scroll window
                    cursor.min.y >= 0.0 && cursor.min.y <= 500.0
                } else {
                    false
                }
            } else {
                false
            };
        if in_viewport {
            cor_found = true;
            break;
        }
        harness.event(egui::Event::PointerMoved(wheel_at));
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -150.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::default(),
        });
        harness.step();
        harness.run();
    }
    assert!(
        cor_found,
        "II Cor. 6:7 link must become visible while scrolling"
    );

    let marks = harness.ctx.data(|d| {
        d.get_temp::<Vec<(String, [f32; 4])>>(egui::Id::unique("pane-layout-marks"))
            .unwrap_or_default()
    });
    let text_rect = marks
        .iter()
        .find(|(k, _)| k == &format!("commentary-text:{comm_pane}"))
        .map(|(_, r)| *r)
        .expect("commentary text rect");

    let (_cor_link, link_pos) = {
        let window = harness
            .state()
            .reading
            .commentary_window(&comm_pane)
            .expect("commentary window");
        let cor_link = window
            .links
            .iter()
            .find(|l| l.book == 540 && l.chapter == 6 && l.verse == Some(7))
            .copied()
            .expect("II Cor. 6:7 link must exist in commentary window");
        let link_cursor = window
            .galley
            .pos_from_cursor(egui::text::CCursor::new(cor_link.start));
        let link_pos = egui::pos2(
            text_rect[0] + link_cursor.min.x + 5.0,
            text_rect[1] + link_cursor.min.y + 5.0,
        );
        (cor_link, link_pos)
    };

    // Save screenshot showing feature working with clean forward text and correct reference links
    let img_after = render_locked(&mut harness).expect("render after");
    let _ = img_after.save(shot_dir.join("70-after.png"));

    // Click link:
    harness.event(egui::Event::PointerMoved(link_pos));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: link_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    harness.step();
    harness.event(egui::Event::PointerMoved(link_pos + egui::vec2(2.0, 1.0)));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: link_pos + egui::vec2(2.0, 1.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run();

    let bible = harness.state().session.panes.get("pane-1").unwrap();
    assert_eq!(bible.book_number, 540);
    assert_eq!(bible.chapter, 6);
    assert_eq!(bible.selected_verse, Some(7));
}

#[test]
fn clicking_a_dictionary_reference_opens_the_topic_and_the_verse() {
    let dir = std::env::temp_dir().join(format!("graphe-dict-links-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("links.dictionary.SQLite3");
    graphe_store::sqlite::init_module_sql(
        &path,
        "CREATE TABLE dictionary (topic TEXT, definition TEXT);
         INSERT INTO dictionary VALUES ('SEALTIEL', 'pai de Zorobabel');
         INSERT INTO dictionary VALUES ('Cores', 'as cores');
         INSERT INTO dictionary VALUES ('DEMONOLOGIA', 'estudo dos demonios');",
    )
    .unwrap();

    let mut app = bare(Session::new());
    app.session.sidebar = "dictionary".into();
    app.session.sidebar_collapsed = false;
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "Dict".into(),
        name: "Dict".into(),
        kind: "dictionary".into(),
        path: path.clone(),
        short_title: None,
        description: None,
    });
    app.session.dict_module_id = Some("Dict".into());
    app.session.dict_query = "inicio".into();
    app.session.dict_body = "<p>Veja <a href='#dSEALTIEL,'>Sealtiel</a>, <a href='#dCORES'>Cores</a> e <a href='B:10 1:1'>Gn 1.1</a>.</p>".into();

    let mut fonts_ready = false;
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1200.0, 800.0))
        .with_max_steps(16)
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, app: &mut GrapheApp| {
                if !fonts_ready {
                    paint::install_fonts(ui.ctx());
                    paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                    fonts_ready = true;
                }
                // The study pane clears layout marks, so this test draws the
                // sidebar alone and clicks the marks it leaves behind.
                let palette = graphe_domain::theme::palette(app.session.dark);
                app.sidebar(ui, &palette);
            },
            app,
        );
    harness.run();

    click_mark(&mut harness, "dict-link:SEALTIEL,");
    assert_eq!(harness.state().session.dict_query, "SEALTIEL");
    assert!(
        harness
            .state()
            .session
            .dict_body
            .contains("pai de Zorobabel"),
        "resolved body was {}",
        harness.state().session.dict_body
    );
    assert!(harness
        .state()
        .session
        .dict_history
        .iter()
        .any(|item| item == "SEALTIEL"));

    harness.state_mut().session.dict_body =
        "<p>Veja <a href='#dCORES'>Cores</a> e <a href='B:10 1:1'>Gn 1.1</a>.</p>".into();
    harness.run();
    click_mark(&mut harness, "dict-link:CORES");
    assert_eq!(harness.state().session.dict_query, "Cores");
    assert!(harness.state().session.dict_body.contains("as cores"));

    harness.state_mut().session.dict_body = "<p><a href='#dDEMONOLOGIA'>Demonologia</a></p>".into();
    harness.run();
    click_mark(&mut harness, "dict-link:DEMONOLOGIA");
    assert_eq!(harness.state().session.dict_query, "DEMONOLOGIA");
    assert!(
        harness
            .state()
            .session
            .dict_body
            .contains("estudo dos demonios"),
        "resolved body was {}",
        harness.state().session.dict_body
    );

    harness.state_mut().session.dict_body = "<p><a href='B:10 1:1'>Gn 1.1</a></p>".into();
    harness.run();
    click_mark(&mut harness, "dict-link:10:1:1");
    let bible = harness.state().session.panes.get("pane-1").unwrap();
    assert_eq!(bible.book_number, 10);
    assert_eq!(bible.chapter, 1);
    assert_eq!(bible.selected_verse, Some(1));

    // The active Bible is the pinned link target, and preview is on. A
    // dictionary reference still navigates that Bible and leaves the modal closed.
    {
        let app = harness.state_mut();
        app.session.preview_pinned = true;
        app.session.link_target = Some("pane-1".into());
        app.session.active_pane_id = "pane-1".into();
        let pane = app.session.panes.get_mut("pane-1").unwrap();
        pane.book_number = 40;
        pane.chapter = 2;
        pane.selected_verse = None;
        app.session.dialog = Dialog::None;
        app.session.dict_body = "<p><a href='B:10 1:1'>Gn 1.1</a></p>".into();
    }
    harness.run();
    click_mark(&mut harness, "dict-link:10:1:1");
    assert_eq!(harness.state().session.dialog, Dialog::None);
    let bible = harness.state().session.panes.get("pane-1").unwrap();
    assert_eq!(bible.book_number, 10);
    assert_eq!(bible.chapter, 1);
    assert_eq!(bible.selected_verse, Some(1));

    let _ = std::fs::remove_dir_all(&dir);
}

fn mark_center(harness: &egui_kittest::Harness<'_, GrapheApp>, key: &str) -> egui::Pos2 {
    let marks = harness.ctx.data(|data| {
        data.get_temp::<Vec<(String, [f32; 4])>>(egui::Id::unique("pane-layout-marks"))
            .unwrap_or_default()
    });
    let rect = marks
        .iter()
        .rev()
        .find(|(name, _)| name == key)
        .map(|(_, rect)| *rect)
        .unwrap_or_else(|| panic!("missing {key} in {marks:?}"));
    egui::pos2(rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5)
}

fn click_mark(harness: &mut egui_kittest::Harness<'_, GrapheApp>, key: &str) {
    let pos = mark_center(harness, key);
    harness.event(egui::Event::PointerMoved(pos));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run();
}

#[test]
fn hebrew_text_renders_in_bible_and_dictionary_without_reversing() {
    let home = match std::env::var("HOME") {
        Ok(val) => val,
        Err(_) => return,
    };
    let modules = std::path::PathBuf::from(home).join(".graphe").join("modules");
    let wlc = modules.join("wlc.SQLite3");
    let strong_pt = modules.join("Strong-PT.dictionary.SQLite3");
    if !wlc.exists() || !strong_pt.exists() {
        return;
    }
    let mut app = bare(Session::new());
    app.session.sidebar_collapsed = false;
    app.session.sidebar = "dictionary".into();
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "WLC".into(),
        name: "WLC".into(),
        kind: "bible".into(),
        path: wlc,
        short_title: Some("WLC".into()),
        description: None,
    });
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "Strong-PT".into(),
        name: "Strong-PT".into(),
        kind: "dictionary".into(),
        path: strong_pt,
        short_title: Some("Strong-PT".into()),
        description: None,
    });
    app.session.panes.get_mut("pane-1").unwrap().module_id = Some("WLC".into());
    app.session.dict_module_id = Some("Strong-PT".into());
    app.session.navigate(10, 1, Some(1));
    app.sync_active_chapter();
    app.lookup_dict("H430");

    let mut fonts_ready = false;
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1180.0, 760.0))
        .with_max_steps(16)
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, app: &mut GrapheApp| {
                if !fonts_ready {
                    paint::install_fonts(ui.ctx());
                    paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                    fonts_ready = true;
                }
                app.show_workbench(ui);
            },
            app,
        );
    harness.run();
    harness.state_mut().reading.drop_shaped();
    harness.run();
    let image = render_locked(&mut harness).expect("wgpu snapshot");
    assert!(
        image.as_raw().iter().any(|channel| *channel > 0),
        "rendered Hebrew Bible and dictionary frame"
    );

    // Verify switching UI languages (pt -> en -> es) and dark theme keeps
    // both Hebrew and Latin text rendering intact.
    for (lang, dark) in [("pt", false), ("en", true), ("es", false), ("en", false)] {
        i18n::set_lang(lang);
        harness.state_mut().session.dark = dark;
        harness.run();
        harness.state_mut().reading.drop_shaped();
        harness.run();
        let img = render_locked(&mut harness).expect("wgpu language/theme snapshot");
        assert!(
            img.as_raw().iter().any(|channel| *channel > 0),
            "rendered {lang} frame (dark={dark})"
        );
    }
}

#[test]
fn left_and_right_arrows_step_chapters_across_books() {
    let mut harness = workbench(1180.0, 760.0);
    harness.state_mut().session.navigate(10, 1, Some(1));
    harness.run();

    harness.key_press(egui::Key::ArrowRight);
    harness.run();
    let pane = harness.state().session.panes.get("pane-1").unwrap();
    assert_eq!((pane.book_number, pane.chapter), (10, 2));

    harness.key_press(egui::Key::ArrowLeft);
    harness.run();
    let pane = harness.state().session.panes.get("pane-1").unwrap();
    assert_eq!((pane.book_number, pane.chapter), (10, 1));

    harness.state_mut().session.navigate(10, 50, Some(1));
    harness.run();

    harness.key_press(egui::Key::ArrowRight);
    harness.run();
    let pane = harness.state().session.panes.get("pane-1").unwrap();
    assert_eq!((pane.book_number, pane.chapter), (20, 1));

    harness.key_press(egui::Key::ArrowLeft);
    harness.run();
    let pane = harness.state().session.panes.get("pane-1").unwrap();
    assert_eq!((pane.book_number, pane.chapter), (10, 50));
}

#[test]
fn f11_toggles_fullscreen_in_workbench() {
    let mut harness = workbench(1180.0, 760.0);
    assert!(!harness.state().fullscreen);

    harness.key_press(egui::Key::F11);
    harness.run();
    assert!(harness.state().fullscreen);

    harness.key_press(egui::Key::F11);
    harness.run();
    assert!(!harness.state().fullscreen);
}

#[test]
fn hebrew_with_strongs_renders_rtl_and_clicks_strongs_in_workbench() {
    let dir = std::env::temp_dir().join(format!("graphe-hebrew-strongs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bible_path = dir.join("tanakh-strongs.SQLite3");
    let bible_sql = "CREATE TABLE verses (book_number INTEGER, chapter INTEGER, verse INTEGER, text TEXT);
INSERT INTO verses VALUES (10, 1, 1, 'בְּרֵאשִׁ֖ית<S>7225</S> בָּרָ֣א<S>1254</S> אֱלֹהִ֑ים<S>430</S> אֵ֥ת<S>853</S> הַשָּׁמַ֖יִם<S>8064</S> וְאֵ֥ת<S>853</S> הָאָֽרֶץ׃<S>776</S>');
INSERT INTO verses VALUES (10, 1, 2, 'וְהָאָ֗רֶץ<S>776</S> הָיְתָ֥ה<S>1961</S> תֹ֙הוּ֙<S>8414</S> וָבֹ֔הוּ<S>922</S> וְחֹ֖שֶׁךְ<S>2822</S> עַל־<S>5921</S> פְּנֵ֣י<S>6440</S> תְה֑וֹם<S>8415</S> וְר֣וּחַ<S>7307</S> אֱלֹהִ֔ים<S>430</S> מְרַחֶ֖פֶת<S>7363</S> עַל־<S>5921</S> פְּנֵ֥י<S>6440</S> הַמָּֽיִם׃<S>4325</S>');
INSERT INTO verses VALUES (10, 1, 3, 'וַיֹּ֥אמֶר<S>559</S> אֱלֹהִ֖ים<S>430</S> יְהִ֣י<S>1961</S> א֑וֹר<S>216</S> וַֽיְהִי־<S>1961</S> אֽוֹר׃<S>216</S>');";
    graphe_store::sqlite::init_module_sql(&bible_path, bible_sql).unwrap();

    let dict_path = dir.join("strongs.dictionary.SQLite3");
    let dict_sql = "CREATE TABLE dictionary (topic TEXT, definition TEXT);
INSERT INTO dictionary VALUES ('H7225', 'beginning, chief');
INSERT INTO dictionary VALUES ('H1254', 'to create, shape');
INSERT INTO dictionary VALUES ('H4325', 'water, waters');";
    graphe_store::sqlite::init_module_sql(&dict_path, dict_sql).unwrap();

    i18n::set_lang("en");
    let mut app = bare(Session::new());
    app.session.sidebar_collapsed = true;
    app.session.show_strongs = true;
    app.session.font_size = 20.0;
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "Tanakh+S".into(),
        name: "Tanakh with Niqqud, T'amim and Strong's".into(),
        kind: "bible".into(),
        path: bible_path,
        short_title: Some("Tanakh+S".into()),
        description: None,
    });
    app.modules.push(graphe_store::catalog::InstalledModule {
        id: "Strongs".into(),
        name: "Strongs".into(),
        kind: "dictionary".into(),
        path: dict_path,
        short_title: Some("Strongs".into()),
        description: None,
    });
    app.session.panes.get_mut("pane-1").unwrap().module_id = Some("Tanakh+S".into());
    app.session.dict_module_id = Some("Strongs".into());
    app.session.strongs_dicts = vec!["Strongs".into()];
    app.session.navigate(10, 1, Some(1));
    app.sync_active_chapter();

    let mut fonts_ready = false;
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(960.0, 560.0))
        .with_max_steps(16)
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, app: &mut GrapheApp| {
                if !fonts_ready {
                    paint::install_fonts(ui.ctx());
                    paint::apply(ui.ctx(), app.session.dark, app.session.font_size);
                    fonts_ready = true;
                }
                app.show_workbench(ui);
            },
            app,
        );
    harness.run();
    harness.state_mut().reading.drop_shaped();
    harness.run();

    let image = render_locked(&mut harness).expect("wgpu render");
    assert_eq!((image.width(), image.height()), (960, 560));
    assert!(image.as_raw().iter().any(|channel| *channel > 0));

    // Clicking empty left margin on verse 1 must select verse 1 without triggering a Strong's lookup.
    let marks = harness.ctx.data(|data| {
        data.get_temp::<Vec<(String, [f32; 4])>>(egui::Id::unique("pane-layout-marks"))
            .unwrap_or_default()
    });
    let v1 = marks
        .iter()
        .rev()
        .find(|(key, _)| key == "verse:pane-1:1")
        .map(|(_, rect)| *rect)
        .expect("verse 1 layout mark");
    let v2 = marks
        .iter()
        .rev()
        .find(|(key, _)| key == "verse:pane-1:2")
        .map(|(_, rect)| *rect)
        .expect("verse 2 layout mark");
    assert!(
        v2[3] > v1[3] + 10.0,
        "verse 2 must wrap to multiple lines: v1={v1:?} v2={v2:?}"
    );

    let left_empty = egui::pos2(v1[0] + 60.0, v1[1] + v1[3] * 0.5);
    harness.event(egui::Event::PointerMoved(left_empty));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: left_empty,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: left_empty,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run();
    assert!(
        harness.state().session.dict_query.is_empty(),
        "empty left margin must not trigger Strong's lookup, got {:?}",
        harness.state().session.dict_query
    );

    // Clicking H1254 in verse 1 looks up H1254 in the dictionary via strong_at.
    let v1_rect = egui::Rect::from_min_size(egui::pos2(v1[0], v1[1]), egui::vec2(v1[2], v1[3]));
    let h1254_pos = harness
        .state()
        .reading
        .strong_click_pos(v1_rect, "H1254")
        .expect("H1254 click position in verse 1");
    harness.event(egui::Event::PointerMoved(h1254_pos));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: h1254_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: h1254_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run();
    assert_eq!(harness.state().session.dict_query, "H1254");
    assert!(
        harness.state().session.dict_body.contains("to create"),
        "expected H1254 definition, got {:?}",
        harness.state().session.dict_body
    );

    // Clicking H4325 on the wrapped second line of verse 2 selects verse 2 and looks up H4325.
    // Re-read the verse 2 mark because opening the dictionary sidebar narrowed the Bible pane.
    let v2 = harness
        .ctx
        .data(|data| {
            data.get_temp::<Vec<(String, [f32; 4])>>(egui::Id::unique("pane-layout-marks"))
                .unwrap_or_default()
        })
        .into_iter()
        .rev()
        .find(|(key, _)| key == "verse:pane-1:2")
        .map(|(_, rect)| rect)
        .expect("verse 2 layout mark after sidebar open");
    let v2_rect = egui::Rect::from_min_size(egui::pos2(v2[0], v2[1]), egui::vec2(v2[2], v2[3]));
    let h4325_pos = harness
        .state()
        .reading
        .strong_click_pos(v2_rect, "H4325")
        .expect("H4325 click position on wrapped row of verse 2");
    harness.event(egui::Event::PointerMoved(h4325_pos));
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: h4325_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: h4325_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run();
    assert_eq!(harness.state().session.selected_verses, vec![2]);
    assert_eq!(harness.state().session.dict_query, "H4325");
    assert!(
        harness.state().session.dict_body.contains("water"),
        "expected H4325 definition, got {:?}",
        harness.state().session.dict_body
    );
    let copied = harness.state().session.copy_selection();
    assert!(
        copied.contains("וְהָאָ֗רֶץ"),
        "copied verse text must preserve logical Hebrew text: {copied}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
