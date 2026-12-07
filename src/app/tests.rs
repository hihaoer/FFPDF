use super::*;
use crate::engine::tests::fixture_path;
use crate::ui::viewer::PageSnapshot;
use crate::ui::viewer::tests::on_screen;
use iced::advanced::image as iced_image;

/// Runs updates until `done`, as the engine's wake-ups would.
fn settle(app: &mut App, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);

    while !done(app) {
        assert!(Instant::now() < deadline, "the view never settled");

        std::thread::sleep(Duration::from_millis(2));
        let _ = app.update(Message::Engine);
    }
}

fn settle_scroll(app: &mut App) {
    if app.tab.viewer.scrolling() {
        let _ = app.update(Message::Animate(
            Instant::now() + Duration::from_millis(500),
        ));
    }
}

fn settle_thumbnails(app: &mut App) {
    settle(app, |app| {
        (0..app.tab.viewer.page_count()).all(|page| app.tab.viewer.thumbnail(page).is_some())
    });
}

fn seed_thumbnails(app: &mut App) {
    for page in 0..app.tab.viewer.page_count() {
        app.tab.viewer.insert_thumbnail(
            page,
            engine::Bitmap {
                width: 1,
                height: 1,
                rgba: vec![page as u8 * 40, 99, 77, 255],
            },
        );
    }
}

fn assert_thumbnail_source(app: &App, slot: u32, source: u32) {
    let iced_image::Handle::Rgba { pixels, .. } = app.tab.viewer.thumbnail(slot).unwrap() else {
        panic!("expected rgba pixels");
    };
    assert_eq!(pixels[0], source as u8 * 40);
}

#[test]
fn reading_record_restores_through_the_app_open_lifecycle() {
    let record_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../TEMP/reading-app-roundtrip-{}.json",
        std::process::id()
    ));
    let (mut first, _) = App::boot(Options::default());
    first.remember_reading = true;
    first.reading_path = Some(record_path.clone());
    first.open(fixture_path());
    settle(&mut first, |app| app.tab.viewer.document().is_some());
    let _ = first.update(Message::GoTo(1));
    let _ = first.update(Message::Viewer(Interaction::Panned { dx: 0.0, dy: 150.0 }));
    let _ = first.update(Message::Tick(Instant::now() + Duration::from_secs(5)));
    let expected = first.tab.viewer.reading_position();
    assert!(
        !record_path.exists(),
        "Reading operations must not write a record"
    );
    let _ = first.update(Message::WindowAction(WindowAction::Close));
    assert_eq!(
        crate::reading::Store::load(&record_path).get(&fixture_path()),
        Some(expected.clone())
    );
    let (mut reopened, _) = App::boot(Options::default());
    reopened.remember_reading = true;
    reopened.reading_path = Some(record_path);
    reopened.open(fixture_path());
    settle(&mut reopened, |app| app.tab.viewer.document().is_some());
    assert_eq!(reopened.tab.viewer.reading_position().page, expected.page);
    assert!((reopened.tab.viewer.reading_position().top - expected.top).abs() < 0.1);
    for size in [Size::new(900.0, 700.0), Size::new(1100.0, 850.0)] {
        let _ = reopened.update(Message::Viewer(Interaction::Resized(size)));
        assert_eq!(reopened.tab.viewer.reading_position().page, expected.page);
    }
}

#[test]
fn user_reading_record_probe_when_requested() {
    if std::env::var_os("FOLIO_READING_PROBE").is_none() {
        return;
    }
    let dir = crate::preferences::directory().unwrap();
    let path = dir.join("reading.json");
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for entry in raw["entries"].as_array().unwrap() {
        let file = PathBuf::from(entry["path"].as_str().unwrap());
        let saved = crate::reading::Store::load(&path)
            .get(&file)
            .expect("Existing user record must match its PDF");
        let (mut app, _) = App::boot(Options::default());
        app.remember_reading = true;
        app.reading_path = Some(path.clone());
        app.tab.reading_suppressed = true;
        app.open(file);
        app.tab.reading_suppressed = true;
        settle(&mut app, |app| app.tab.viewer.document().is_some());
        assert_eq!(app.tab.viewer.reading_position().page, saved.page);
        assert!((app.tab.viewer.reading_position().top - saved.top).abs() < 1.0);
        for size in [Size::new(1100.0, 850.0), Size::new(800.0, 600.0)] {
            let _ = app.update(Message::Viewer(Interaction::Resized(size)));
            assert_eq!(app.tab.viewer.reading_position().page, saved.page);
        }
        println!(
            "User record restored at page {}, offset {}",
            saved.page + 1,
            saved.top
        );
    }
}

#[test]
fn settings_and_file_menu_work_without_a_document() {
    let (mut app, _) = App::boot(Options::default());
    let _ = app.update(Message::ToggleMore);
    assert!(app.more_open);
    let _ = app.update(Message::ShowSettings);
    assert!(!app.more_open);
    assert_eq!(app.dialog.as_ref().unwrap().kind, dialog::Kind::Settings);
    let _ = app.update(Message::DialogConfirm);
    assert!(!app.document_busy());
    let _ = app.update(Message::ShowAbout);
    assert_eq!(app.dialog.as_ref().unwrap().kind, dialog::Kind::About);
}

#[test]
fn middle_pan_takes_over_animations_tracks_the_mouse_and_clamps_each_axis() {
    for double in [false, true] {
        let (mut app, _) = App::boot(Options {
            sidebar: Some("hidden".into()),
            ..Options::default()
        });
        app.tab.viewer.set_document(Arc::new(engine::DocInfo {
            id: 1,
            path: PathBuf::new(),
            title: String::new(),
            pages: vec![
                engine::PageSize {
                    width: 612.0,
                    height: 792.0
                };
                30
            ],
            outline: Vec::new(),
        }));
        app.tab.order.reset(30);
        app.tab.viewer_order.reset(30);
        let _ = app.update(Message::SetReadingLayout(double));
        app.tab.viewer.zoom_to(3.0, None);
        app.tab.viewer.scroll_by(500.0, 500.0);
        app.tab.viewer.animate_to_page(20);
        let _ = app.update(Message::Viewer(Interaction::Panned { dx: 0.0, dy: 0.0 }));
        assert!(!app.tab.viewer.scrolling());
        assert!(app.view_transition.is_none());
        let before = app.tab.viewer.page_rect(0);
        let _ = app.update(Message::Viewer(Interaction::Panned {
            dx: -100.0,
            dy: -80.0,
        }));
        let after = app.tab.viewer.page_rect(0);
        assert!((after.x - before.x - 100.0).abs() < 1.0);
        assert!((after.y - before.y - 80.0).abs() < 1.0);
        app.tab.viewer.set_fit(Fit::Width);
        let before = app.tab.viewer.page_rect(0);
        let _ = app.update(Message::Viewer(Interaction::Panned {
            dx: 100000.0,
            dy: -100000.0,
        }));
        let at_top = app.tab.viewer.page_rect(0);
        assert_eq!(at_top.x, before.x, "a fitting horizontal axis stays still");
        assert!(at_top.y >= 0.0, "panning stops at the top boundary");
    }
}

#[test]
fn thumbnail_click_scrolls_in_reading_but_keeps_magic_move_from_organizer() {
    for double in [false, true] {
        let (mut app, _) = App::boot(Options {
            sidebar: Some("hidden".into()),
            ..Options::default()
        });
        app.tab.viewer.set_document(Arc::new(engine::DocInfo {
            id: 1,
            path: PathBuf::new(),
            title: String::new(),
            pages: vec![
                engine::PageSize {
                    width: 612.0,
                    height: 792.0
                };
                20
            ],
            outline: Vec::new(),
        }));
        app.tab.order.reset(20);
        app.tab.viewer_order.reset(20);
        app.tab.organizer.set_document(20);
        let _ = app.update(Message::SetReadingLayout(double));
        app.tab.viewer.go_to_page(0);
        let _ = app.update(Message::SidebarPageClicked { source: 12 });
        assert_eq!(app.tab.view_mode, ViewMode::Reader);
        assert_eq!(app.tab.viewer.is_double_page(), double);
        assert_eq!(
            app.tab.viewer.current_page(),
            0,
            "the initial frame stays in place"
        );
        assert!(app.tab.viewer.scrolling());
        assert!(app.view_transition.is_none());
        let _ = app.update(Message::Animate(
            Instant::now() + Duration::from_millis(500),
        ));
        assert_eq!(app.tab.viewer.current_page(), 12);
        assert!(!app.tab.viewer.scrolling());
        let _ = app.update(Message::SetView(ViewMode::Organizer));
        let _ = app.update(Message::ToggleSidebar);
        let _ = app.update(Message::SidebarPageClicked { source: 3 });
        assert_eq!(app.tab.view_mode, ViewMode::Reader);
        assert_eq!(app.tab.viewer.is_double_page(), double);
        assert_eq!(app.tab.viewer.current_page(), 3);
        assert!(!app.tab.viewer.scrolling());
        assert!(app.view_transition.is_some());
    }
}

#[test]
fn navigation_resolves_sources_against_loaded_order_and_preserves_slot_top() {
    let (mut app, _) = App::boot(Options {
        sidebar: Some("hidden".into()),
        window_size: Some(Size::new(1200.0, 800.0)),
        ..Options::default()
    });
    app.tab.viewer.set_document(Arc::new(engine::DocInfo {
        id: 1,
        path: PathBuf::new(),
        title: String::new(),
        pages: vec![
            engine::PageSize {
                width: 612.0,
                height: 792.0,
            };
            20
        ],
        outline: Vec::new(),
    }));
    app.tab.order.reset(20);
    app.tab.edits.reset(20);
    app.tab.viewer_order.reset(20);
    app.tab.order.move_source(3, 0);
    app.tab.viewer_order.move_source(12, 0);
    app.tab.viewer.set_viewport(Size::new(1200.0, 800.0));
    app.tab.viewer.go_to_page(0);
    assert_eq!(app.current_page(), 0);
    assert_eq!(app.current_source(), 12);

    app.navigate(navigation::Request {
        destination: navigation::Destination::Source(3),
        effect: navigation::Effect::Smooth,
        record: false,
    });
    assert_eq!(app.current_page(), 0);
    assert!(app.tab.viewer.scrolling());
    let _ = app.update(Message::Animate(
        Instant::now() + Duration::from_millis(500),
    ));
    assert_eq!(app.current_page(), 4);
    assert_eq!(app.current_source(), 3);
    assert!(!app.tab.viewer.scrolling());

    app.navigate(navigation::Request {
        destination: navigation::Destination::LoadedSlot {
            page: 4,
            top: Some(180.0),
        },
        effect: navigation::Effect::Immediate,
        record: false,
    });
    assert_eq!(app.current_page(), 4);
    assert!((app.tab.viewer.reading_position().top - 180.0).abs() < 0.01);

    app.navigate(navigation::Request {
        destination: navigation::Destination::Source(99),
        effect: navigation::Effect::Immediate,
        record: false,
    });
    assert_eq!(app.current_page(), 4);
    assert_eq!(app.current_source(), 3);
}

#[test]
fn passive_scroll_observation_refreshes_page_input_without_starting_navigation() {
    let (mut app, _) = App::boot(Options {
        sidebar: Some("hidden".into()),
        window_size: Some(Size::new(1200.0, 800.0)),
        ..Options::default()
    });
    app.tab.viewer.set_document(Arc::new(engine::DocInfo {
        id: 1,
        path: PathBuf::new(),
        title: String::new(),
        pages: vec![
            engine::PageSize {
                width: 612.0,
                height: 792.0,
            };
            20
        ],
        outline: Vec::new(),
    }));
    app.tab.order.reset(20);
    app.tab.edits.reset(20);
    app.tab.viewer_order.reset(20);
    app.tab.viewer.set_viewport(Size::new(1200.0, 800.0));
    app.tab.viewer.go_to_page(0);
    app.refresh_page_input();

    let _ = app.update(Message::Viewer(Interaction::ScrolledTo { fraction: 0.5 }));

    assert!(app.current_page() > 0);
    assert_eq!(app.tab.page_input, (app.current_page() + 1).to_string());
    assert!(!app.tab.viewer.scrolling());
    let expected = reader_wanted(&mut app.tab.viewer, &[]);
    assert_eq!(
        app.tab.last_wanted.as_ref().map(|(_, wanted)| wanted),
        Some(&expected)
    );
}

#[test]
fn animate_drains_pending_engine_events_before_sync() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        sidebar: Some("hidden".into()),
        ..Options::default()
    });
    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });

    let _ = app.update(Message::SetReadingLayout(true));
    let _ = app.update(Message::GoTo(2));
    assert!(app.tab.viewer.scrolling());

    let before_received = app.tab.viewer.wanted(0..0).received;

    // Wait until the worker emits at least one tile and flags `pending`.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.tab.pending.load(Ordering::Acquire) {
        assert!(
            Instant::now() < deadline,
            "engine should emit events after jumping"
        );
        std::thread::sleep(Duration::from_millis(2));
    }

    let _ = app.update(Message::Animate(
        Instant::now() + Duration::from_millis(500),
    ));
    assert!(!app.tab.viewer.scrolling());
    let after_received = app.tab.viewer.wanted(0..0).received;
    assert!(
        after_received > before_received,
        "Animate must drain pending engine tiles before sync ({after_received} <= {before_received})"
    );
}

#[test]
fn immersive_toggle_restores_sidebar_and_toasts_in_both_views() {
    let (mut app, _) = App::boot(Options::default());
    for mode in [ViewMode::Reader, ViewMode::Organizer] {
        app.set_view(mode);
        let sidebar = app.sidebar.open;
        let _ = app.update(Message::ToggleImmersive);
        assert!(app.immersive);
        assert!(app.toast.as_ref().unwrap().text.contains("已进入沉浸模式"));
        assert_eq!(app.sidebar.open, sidebar);
        let _ = app.update(Message::ToggleImmersive);
        assert!(!app.immersive);
        assert!(app.toast.as_ref().unwrap().text.contains("已退出沉浸模式"));
        assert_eq!(app.sidebar.open, sidebar);
        assert_eq!(app.tab.view_mode, mode);
    }
    let _ = app.update(Message::SetReadingLayout(true));
    assert_eq!(app.tab.view_mode, ViewMode::Reader);
    assert!(app.tab.viewer.is_double_page());
    let _ = app.update(Message::SetReadingLayout(false));
    assert!(!app.tab.viewer.is_double_page());
}

#[test]
fn presentation_starts_from_first_or_current_and_restores_reading_state() {
    for (from_current, expected) in [(false, 0), (true, 7)] {
        let (mut app, _) = App::boot(Options {
            sidebar: Some("hidden".into()),
            window_size: Some(Size::new(1200.0, 800.0)),
            ..Options::default()
        });
        app.tab.viewer.set_document(Arc::new(engine::DocInfo {
            id: 1,
            path: PathBuf::new(),
            title: String::new(),
            pages: vec![
                engine::PageSize {
                    width: 612.0,
                    height: 792.0,
                };
                20
            ],
            outline: Vec::new(),
        }));
        app.tab.order.reset(20);
        app.tab.viewer_order.reset(20);
        app.tab.viewer.set_viewport(Size::new(1200.0, 800.0));
        app.tab.viewer.set_double_page(true);
        app.tab.viewer.zoom_to(1.4, None);
        app.tab.viewer.go_to_page(7);
        let before = app.tab.viewer.reading_position();
        let _ = app.update(Message::ToggleImmersive);
        assert!(app.immersive);
        let modifiers = if from_current {
            keyboard::Modifiers::SHIFT
        } else {
            keyboard::Modifiers::default()
        };

        let _ = app.key_pressed(Key::Named(Named::F5), modifiers);

        assert!(app.presenting());
        assert!(app.immersive);
        assert_eq!(app.tab.view_mode, ViewMode::Reader);
        assert!(app.tab.viewer.is_presenting());
        assert!(!app.tab.viewer.is_double_page());
        assert_eq!(app.tab.viewer.fit(), Fit::Page);
        assert_eq!(app.tab.viewer.current_page(), expected);
        assert!(!app.presentation.as_ref().unwrap().cursor_visible);
        assert!(app.presentation.as_ref().unwrap().mouse_since.is_some());

        let _ = app.update(Message::WindowSize(Size::new(1200.0, 800.0)));
        let _ = app.update(Message::PresentationMouseMoved);
        assert!(!app.presentation.as_ref().unwrap().cursor_visible);

        app.presentation.as_mut().unwrap().mouse_since =
            Some(Instant::now() - presentation::PRESENTATION_CURSOR_SETTLE);
        let _ = app.update(Message::PresentationMouseMoved);
        assert!(app.presentation.as_ref().unwrap().cursor_visible);
        let since = app.presentation.as_ref().unwrap().mouse_since.unwrap();
        let _ = app.update(Message::Tick(since + Duration::from_millis(2999)));
        assert!(app.presentation.as_ref().unwrap().cursor_visible);
        let _ = app.update(Message::Tick(
            since + presentation::PRESENTATION_CURSOR_IDLE,
        ));
        assert!(!app.presentation.as_ref().unwrap().cursor_visible);

        let _ = app.update(Message::PresentationMouseMoved);
        assert!(app.presentation.as_ref().unwrap().cursor_visible);

        let _ = app.key_pressed(
            Key::Named(Named::ArrowRight),
            keyboard::Modifiers::default(),
        );
        assert_eq!(app.tab.viewer.current_page(), expected + 1);

        let _ = app.update(Message::Viewer(Interaction::PresentationStep(1)));
        assert_eq!(app.tab.viewer.current_page(), expected + 2);

        let _ = app.key_pressed(Key::Named(Named::End), keyboard::Modifiers::default());
        assert_eq!(app.tab.viewer.current_page(), 19);

        let sidebar = app.sidebar.open;
        app.more_open = true;
        for key in ["o", "p", "e", "b", "f", "r"] {
            let _ = app.key_pressed(Key::Character(key.into()), keyboard::Modifiers::COMMAND);
        }
        assert_eq!(app.tab.viewer.current_page(), 19);
        assert!(app.more_open);
        assert_eq!(app.sidebar.open, sidebar);
        assert!(app.dialog.is_none());
        assert!(!app.tab.find.open);
        assert!(!app.tab.edits.dirty());
        assert!(!app.document_busy());

        let _ = app.update(Message::Escape);

        assert!(!app.presenting());
        assert!(!app.tab.viewer.is_presenting());
        assert_eq!(app.tab.view_mode, ViewMode::Reader);
        assert!(app.tab.viewer.is_double_page());
        assert_eq!(app.tab.viewer.fit(), Fit::Manual);
        assert!(app.immersive);
        let after = app.tab.viewer.reading_position();
        assert_eq!(app.tab.viewer.current_page(), 19);
        assert_eq!(after.zoom, before.zoom);
        assert_eq!(after.fit, before.fit);
        assert_eq!(after.double, before.double);
    }
}

#[test]
fn shift_f5_uses_the_focused_organizer_page_and_escape_restores_organizer() {
    let (mut app, _) = App::boot(Options {
        sidebar: Some("hidden".into()),
        ..Options::default()
    });
    app.tab.viewer.set_document(Arc::new(engine::DocInfo {
        id: 1,
        path: PathBuf::new(),
        title: String::new(),
        pages: vec![
            engine::PageSize {
                width: 612.0,
                height: 792.0,
            };
            12
        ],
        outline: Vec::new(),
    }));
    app.tab.order.reset(12);
    app.tab.viewer_order.reset(12);
    app.tab.organizer.set_document(12);
    app.tab.view_mode = ViewMode::Organizer;
    app.tab
        .organizer
        .select(5, keyboard::Modifiers::default(), &app.tab.order);

    let _ = app.key_pressed(Key::Named(Named::F5), keyboard::Modifiers::SHIFT);

    assert_eq!(app.tab.view_mode, ViewMode::Reader);
    assert_eq!(app.tab.viewer.current_page(), 5);
    let _ = app.key_pressed(
        Key::Named(Named::ArrowRight),
        keyboard::Modifiers::default(),
    );
    let _ = app.key_pressed(
        Key::Named(Named::ArrowRight),
        keyboard::Modifiers::default(),
    );
    assert_eq!(app.tab.viewer.current_page(), 7);
    let _ = app.update(Message::Escape);
    assert_eq!(app.tab.view_mode, ViewMode::Organizer);
    assert_eq!(app.tab.viewer.current_page(), 7);
    assert_eq!(app.tab.organizer.focused(), Some(7));
}

#[test]
fn shift_f5_after_reorder_uses_only_the_focused_source_in_a_multi_selection() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        sidebar: Some("hidden".into()),
        ..Options::default()
    });
    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });
    let _ = app.update(Message::SetView(ViewMode::Organizer));
    let opened = app.document().unwrap().id;
    let _ = app.update(Message::OrganizerDrag {
        source: 0,
        slot: 2,
        scroll: 0.0,
        clone: false,
        commit: true,
    });
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != opened)
    });
    assert_eq!(app.tab.order.as_sources(), &[1, 2, 0]);
    assert_eq!(app.tab.viewer_order.as_sources(), &[1, 2, 0]);

    let _ = app.update(Message::SetView(ViewMode::Organizer));
    let _ = app.update(Message::OrganizerClicked {
        slot: 0,
        modifiers: keyboard::Modifiers::default(),
        double_click: false,
    });
    let _ = app.update(Message::OrganizerClicked {
        slot: 2,
        modifiers: keyboard::Modifiers::COMMAND,
        double_click: false,
    });
    assert_eq!(app.tab.organizer.selected.len(), 2);
    assert_eq!(app.tab.organizer.focused(), Some(0));
    let selected = app.tab.organizer.selected.clone();

    let _ = app.key_pressed(Key::Named(Named::F5), keyboard::Modifiers::SHIFT);

    assert_eq!(app.tab.viewer.current_page(), 2);
    assert_eq!(app.viewer_source(2), 0);
    assert_eq!(app.tab.organizer.selected, selected);
    let _ = app.key_pressed(Key::Named(Named::Home), keyboard::Modifiers::default());
    assert_eq!(app.tab.viewer.current_page(), 0);
    let _ = app.key_pressed(Key::Named(Named::End), keyboard::Modifiers::default());
    assert_eq!(app.tab.viewer.current_page(), 2);

    let _ = app.update(Message::Escape);

    assert_eq!(app.tab.view_mode, ViewMode::Organizer);
    assert_eq!(app.tab.viewer.current_page(), 2);
    assert_eq!(app.tab.organizer.focused(), Some(0));
    assert_eq!(app.tab.organizer.selected, [0].into());
}

#[test]
fn presentation_ignores_tab_and_queued_layout_changes_then_restores_reading() {
    for immersive in [false, true] {
        let (mut app, _) = App::boot(Options {
            sidebar: Some("hidden".into()),
            ..Options::default()
        });
        app.tab.viewer.set_document(Arc::new(engine::DocInfo {
            id: 1,
            path: PathBuf::new(),
            title: String::new(),
            pages: vec![
                engine::PageSize {
                    width: 612.0,
                    height: 792.0,
                };
                3
            ],
            outline: Vec::new(),
        }));
        app.tab.order.reset(3);
        app.tab.viewer_order.reset(3);
        app.tab.viewer.set_double_page(true);
        app.tab.viewer.zoom_to(1.75, None);
        app.tab.viewer.go_to_page(1);
        app.immersive = immersive;

        let _ = app.key_pressed(Key::Named(Named::F5), keyboard::Modifiers::default());
        assert!(app.presenting());
        assert!(app.immersive);
        assert!(app.tab.viewer.is_presenting());
        assert!(!app.tab.viewer.is_double_page());
        let page = app.tab.viewer.current_page();

        for status in [iced::event::Status::Ignored, iced::event::Status::Captured] {
            for _ in 0..2 {
                let message = escape(
                    iced_test::simulator::press_key(Key::Named(Named::Tab), None),
                    status,
                    window::Id::unique(),
                )
                .unwrap();
                assert!(matches!(message, Message::ToggleImmersive));
                let _ = app.update(message);
            }
        }
        let _ = app.update(Message::ToggleImmersive);
        let _ = app.update(Message::SetReadingLayout(true));
        let _ = app.update(Message::SetView(ViewMode::Organizer));

        assert!(app.presentation.is_some());
        assert!(app.tab.viewer.is_presenting());
        assert!(app.immersive);
        assert_eq!(app.tab.view_mode, ViewMode::Reader);
        assert!(!app.tab.viewer.is_double_page());
        assert_eq!(app.tab.viewer.current_page(), page);

        let _ = app.update(Message::Viewer(Interaction::PresentationStep(1)));
        let end_page = app.tab.viewer.current_page();
        assert_ne!(end_page, page);
        let message = escape(
            iced_test::simulator::press_key(Key::Named(Named::Escape), None),
            iced::event::Status::Captured,
            window::Id::unique(),
        )
        .unwrap();
        let _ = app.update(message);

        assert!(!app.presenting());
        assert!(!app.tab.viewer.is_presenting());
        assert_eq!(app.tab.view_mode, ViewMode::Reader);
        assert_eq!(app.immersive, immersive);
        assert!(app.tab.viewer.is_double_page());
        assert_eq!(app.tab.viewer.zoom(), 1.75);
        assert_eq!(app.tab.viewer.current_page(), end_page);
    }
}

#[test]
fn dialog_and_find_field_key_boundaries_preserve_baseline_dispatch() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    app.show_dialog(dialog::Kind::Compress);
    let serial = app.jobs.dialog_serial;
    let _ = app.key_pressed(Key::Named(Named::Tab), keyboard::Modifiers::default());
    assert_eq!(app.jobs.dialog_serial, serial);
    assert!(!app.immersive);
    let tab = escape(
        iced_test::simulator::press_key(Key::Named(Named::Tab), None),
        iced::event::Status::Captured,
        window::Id::unique(),
    )
    .unwrap();
    let _ = app.update(tab);
    assert_eq!(app.jobs.dialog_serial, serial);
    assert!(!app.immersive);
    assert!(app.dialog.is_some());

    let sidebar = app.sidebar.open;
    app.more_open = true;
    for key in ["o", "p", "e", "b", "f", "r"] {
        let _ = app.key_pressed(Key::Character(key.into()), keyboard::Modifiers::COMMAND);
    }
    assert_eq!(app.jobs.dialog_serial, serial);
    assert_eq!(app.dialog.as_ref().unwrap().kind, dialog::Kind::Compress);
    assert_eq!(app.sidebar.open, sidebar);
    assert!(app.more_open);
    assert!(!app.tab.find.open);
    assert!(!app.tab.edits.dirty());

    let _ = app.key_pressed(Key::Named(Named::Escape), keyboard::Modifiers::default());
    assert_eq!(app.jobs.dialog_serial, serial + 1);
    let end = app.dialog_motion.started + Duration::from_millis(200);
    let _ = app.handle(Message::Animate(end));
    assert!(app.dialog.is_none());

    let _ = app.update(Message::Find);
    assert!(app.tab.find.open);
    let _ = app.key_pressed(Key::Named(Named::Tab), keyboard::Modifiers::default());
    assert!(!app.immersive);
    let tab = escape(
        iced_test::simulator::press_key(Key::Named(Named::Tab), None),
        iced::event::Status::Captured,
        window::Id::unique(),
    )
    .unwrap();
    let _ = app.update(tab);
    assert!(app.immersive);
    assert!(app.tab.find.open);

    let escape_message = escape(
        iced_test::simulator::press_key(Key::Named(Named::Escape), None),
        iced::event::Status::Captured,
        window::Id::unique(),
    )
    .unwrap();
    let _ = app.update(escape_message);
    assert!(!app.tab.find.open);
}

#[test]
fn baseline_dialog_escape_has_one_or_two_consumers_by_capture_status() {
    for (status, closes) in [
        (iced::event::Status::Ignored, 2),
        (iced::event::Status::Captured, 1),
    ] {
        let (mut app, _) = App::boot(Options {
            file: Some(fixture_path()),
            ..Options::default()
        });
        settle(&mut app, |app| app.document().is_some());
        app.show_dialog(dialog::Kind::Compress);
        let serial = app.jobs.dialog_serial;

        if matches!(status, iced::event::Status::Ignored) {
            let _ = app.key_pressed(Key::Named(Named::Escape), keyboard::Modifiers::default());
        }
        let message = escape(
            iced_test::simulator::press_key(Key::Named(Named::Escape), None),
            status,
            window::Id::unique(),
        )
        .unwrap();
        let _ = app.update(message);
        assert_eq!(app.jobs.dialog_serial, serial + closes);

        let end = app.dialog_motion.started + Duration::from_millis(200);
        let _ = app.handle(Message::Animate(end));
        assert!(app.dialog.is_none());
    }
}

#[test]
fn presentation_does_not_render_a_pending_toast() {
    let (mut app, _) = App::boot(Options {
        sidebar: Some("hidden".into()),
        window_size: Some(Size::new(1200.0, 800.0)),
        ..Options::default()
    });
    app.tab.viewer.set_document(Arc::new(engine::DocInfo {
        id: 1,
        path: PathBuf::new(),
        title: String::new(),
        pages: vec![engine::PageSize {
            width: 612.0,
            height: 792.0,
        }],
        outline: Vec::new(),
    }));
    app.tab.order.reset(1);
    app.tab.viewer_order.reset(1);
    let _ = app.key_pressed(Key::Named(Named::F5), keyboard::Modifiers::default());
    let hash =
        std::env::temp_dir().join(format!("folio-presentation-toast-{}", std::process::id()));
    let hash_file = std::env::temp_dir().join(format!(
        "folio-presentation-toast-{}-tiny-skia.sha256",
        std::process::id()
    ));
    if hash_file.exists() {
        std::fs::remove_file(&hash_file).unwrap();
    }
    let mut simulator = iced_test::Simulator::with_size(
        iced::Settings {
            default_font: ui::font(),
            ..iced::Settings::default()
        },
        Size::new(1200.0, 800.0),
        ui::view(&app),
    );
    simulator
        .snapshot(&app.theme())
        .unwrap()
        .matches_hash(&hash)
        .unwrap();
    drop(simulator);

    app.notify("must stay hidden", Tone::Info);
    assert!(app.toast.is_some());
    let mut simulator = iced_test::Simulator::with_size(
        iced::Settings {
            default_font: ui::font(),
            ..iced::Settings::default()
        },
        Size::new(1200.0, 800.0),
        ui::view(&app),
    );
    assert!(
        simulator
            .snapshot(&app.theme())
            .unwrap()
            .matches_hash(&hash)
            .unwrap()
    );
    std::fs::remove_file(hash_file).unwrap();
}

#[test]
fn v038_transition_snapshots_when_requested() {
    if std::env::var_os("FOLIO_V038_SNAPSHOTS").is_none() {
        return;
    }
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        sidebar: Some("hidden".into()),
        window_size: Some(Size::new(1360.0, 870.0)),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    app.change_view(ViewMode::Organizer, None);
    app.view_transition = None;
    app.sync();
    settle_thumbnails(&mut app);
    app.palette = Palette::DARK;
    let directory = format!("target/v038-reviewed/{}", std::process::id());
    std::fs::create_dir_all(&directory).unwrap();
    for (from, to) in [(0, 1), (1, 0), (0, 2), (2, 0), (1, 2), (2, 1)] {
        let mode = |value| {
            if value == 2 {
                ViewMode::Organizer
            } else {
                ViewMode::Reader
            }
        };
        app.change_view(mode(from), (from != 2).then_some(from == 1));
        app.view_transition = None;
        app.motion.view = Tween::new(1.0);
        app.tab.viewer.go_to_start();
        app.sync();
        settle(&mut app, |app| {
            app.tab.view_mode == ViewMode::Organizer || app.tab.viewer.is_complete()
        });
        app.change_view(mode(to), (to != 2).then_some(to == 1));
        app.sync();
        settle(&mut app, |app| {
            app.tab.view_mode == ViewMode::Organizer || app.tab.viewer.is_complete()
        });
        let start = app.view_transition.as_ref().unwrap().progress.started;
        for elapsed in [0, 115, 230, 345, 500] {
            if elapsed != 0 {
                let _ = app.handle(Message::Animate(start + Duration::from_millis(elapsed)));
            }
            let mut simulator = iced_test::Simulator::with_size(
                iced::Settings {
                    default_font: ui::font(),
                    ..iced::Settings::default()
                },
                app.window_size,
                ui::view(&app),
            );
            simulator
                .snapshot(&app.theme())
                .unwrap()
                .matches_image(format!("{directory}/{from}-{to}-{elapsed}.png"))
                .unwrap();
        }
    }
}

#[test]
fn v037_visual_snapshots_when_requested() {
    if std::env::var_os("FOLIO_V037_SNAPSHOTS").is_none() {
        return;
    }
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        sidebar: Some("hidden".into()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    app.palette = Palette::DARK;
    let directory = format!("target/v037-reviewed/{}", std::process::id());
    std::fs::create_dir_all(&directory).unwrap();
    for (name, mode, double, immersive) in [
        ("single", ViewMode::Reader, false, false),
        ("double", ViewMode::Reader, true, false),
        ("immersive", ViewMode::Reader, true, true),
        ("organizer", ViewMode::Organizer, true, false),
    ] {
        app.set_view(mode);
        app.tab.viewer.set_double_page(double);
        app.immersive = false;
        app.toast = None;
        if immersive {
            let _ = app.update(Message::ToggleImmersive);
        }
        app.motion.view = Tween::new(1.0);
        app.view_transition = None;
        app.tab.viewer.set_viewport(if immersive {
            Size::new(1360.0, 870.0)
        } else {
            ui::page_view_size(Size::new(1360.0, 870.0), 0.0, None)
        });
        app.tab.organizer.set_size(
            Size::new(1360.0, 768.0),
            app.tab.viewer.page_count(),
            &app.tab.order,
        );
        app.sync();
        settle(&mut app, |app| {
            if mode == ViewMode::Reader {
                app.tab.viewer.is_complete()
            } else {
                (0..app.tab.viewer.page_count())
                    .all(|page| app.tab.viewer.thumbnail(page).is_some())
            }
        });
        let mut simulator = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            Size::new(1360.0, 870.0),
            ui::view(&app),
        );
        simulator
            .snapshot(&app.theme())
            .unwrap()
            .matches_image(format!("{directory}/{name}.png"))
            .unwrap();
    }
}

#[test]
fn external_drop_preview_snapshots_when_requested() {
    if std::env::var_os("FOLIO_IMPORT_SNAPSHOTS").is_none() {
        return;
    }
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    settle_thumbnails(&mut app);
    for (zone, mode) in [
        (file_drop::Zone::Sidebar, ViewMode::Reader),
        (file_drop::Zone::Organizer, ViewMode::Organizer),
    ] {
        let _ = app.update(Message::SetView(mode));
        app.motion.view = Tween::new(1.0);
        app.motion.sidebar.value = if zone == file_drop::Zone::Sidebar {
            1.0
        } else {
            0.0
        };
        app.external_drop = file_drop::State {
            path: Some(PathBuf::from("example.png")),
            hovering: true,
            target: Some(file_drop::Target { zone, slot: 1 }),
            ..file_drop::State::default()
        };
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            Size::new(1360.0, 870.0),
            ui::view(&app),
        );
        ui.snapshot(&app.theme())
            .unwrap()
            .matches_image(format!("target/import-preview-reviewed/{zone:?}.png"))
            .unwrap();
    }
}

#[test]
fn switching_documents_offers_cancel_or_save_before_continuing() {
    let path = std::env::temp_dir().join(format!("folio-leave-{}.pdf", std::process::id()));
    std::fs::copy(fixture_path(), &path).unwrap();
    let (mut app, _) = App::boot(Options {
        file: Some(path.clone()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let _ = app.update(Message::Rotate(1));
    settle(&mut app, |app| !app.document_busy());
    assert!(app.tab.edits.dirty());

    // Closing a dirty document offers Cancel or Save before closing.
    let _ = app.update(Message::CloseDocument);
    assert_eq!(app.dialog.as_ref().unwrap().kind, dialog::Kind::Leave);
    assert_eq!(app.document().unwrap().path, path);
    let _ = app.update(Message::DialogClose);
    assert!(app.jobs.leave_action.is_none());
    assert!(app.tab.edits.dirty());
    let _ = app.update(Message::CloseDocument);
    let _ = app.update(Message::LeaveChoice(LeaveChoice::Save));
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_none()
    });
    assert!(!app.tab.edits.dirty());
    let saved = crate::engine::tests::open_path(path.clone());
    assert_eq!(
        saved.doc.pages[0],
        engine::PageSize {
            width: 792.0,
            height: 612.0
        }
    );
    drop(saved);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn external_image_drop_previews_then_inserts_and_undoes_as_one_edit() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let bounds = Rectangle::new(Point::new(20.0, 158.0), Size::new(222.0, 500.0));
    let _ = app.update(Message::SidebarPagesFrame {
        size: bounds.size(),
        bounds,
        animating: false,
    });
    settle_thumbnails(&mut app);
    seed_thumbnails(&mut app);
    let image_path =
        std::env::temp_dir().join(format!("folio-app-drop-{}.png", std::process::id()));
    image::RgbImage::from_pixel(100, 60, image::Rgb([20, 100, 210]))
        .save(&image_path)
        .unwrap();
    let id = app.document().unwrap().id;
    let point = Point::new(100.0, 160.0);
    let _ = app.handle(Message::FileHovered(image_path.clone()));
    let _ = app.handle(Message::ExternalPosition(Some(point)));
    assert_eq!(
        app.external_drop.target,
        Some(file_drop::Target {
            zone: file_drop::Zone::Sidebar,
            slot: 0
        })
    );
    assert_eq!(app.document().unwrap().id, id);
    assert!(!app.tab.edits.can_undo());
    assert_thumbnail_source(&app, 0, 0);
    let _ = app.update(Message::DropAt {
        path: image_path.clone(),
        point: Some(point),
    });
    settle(&mut app, |app| !app.document_busy());
    assert_eq!(app.tab.viewer.page_count(), 4);
    assert_eq!(app.tab.order.as_sources(), &[3, 0, 1, 2]);
    assert!(app.tab.edits.dirty());
    assert_thumbnail_source(&app, 1, 0);
    let _ = app.update(Message::Undo);
    settle(&mut app, |app| !app.document_busy());
    assert_eq!(app.tab.order.as_sources(), &[0, 1, 2]);
    assert!(!app.tab.edits.dirty());
    assert!(!app.tab.edits.can_undo());
    let _ = app.update(Message::Redo);
    settle(&mut app, |app| !app.document_busy());
    assert_eq!(app.tab.viewer.page_count(), 4);
    assert!(app.tab.edits.dirty());
    std::fs::remove_file(image_path).unwrap();
}

#[test]
fn single_page_fit_width_button_resets_zoom_and_pan() {
    for (width, height) in [(400.0, 900.0), (1200.0, 400.0)] {
        let (mut app, _) = App::boot(Options::default());
        app.tab.viewer.set_viewport(Size::new(800.0, 600.0));
        app.tab.viewer.set_document(Arc::new(DocInfo {
            id: 1,
            path: PathBuf::new(),
            title: String::new(),
            pages: vec![engine::PageSize { width, height }],
            outline: Vec::new(),
        }));
        app.tab.viewer.zoom_by(3.0, Some(Point::new(270.0, 200.0)));
        for _ in 0..2 {
            app.tab.viewer.scroll_by(10000.0, 10000.0);
            let _ = app.handle(Message::Fit(Fit::Width));
            let rect = app.tab.viewer.page_rect(0);
            assert_eq!(app.tab.viewer.fit(), Fit::Width);
            assert!((rect.center_x() - 400.0).abs() < 1.1);
            assert!(rect.width > 700.0 && rect.width <= 800.0);
            if height > width {
                assert!(rect.y >= 0.0 && rect.y < 50.0);
            } else {
                assert!((rect.center_y() - 300.0).abs() < 1.1);
            }
        }
    }
}

#[test]
fn image_open_drop_undo_and_save_preserve_original() {
    let root = std::env::temp_dir().join(format!("folio-image-session-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("scan.PNG");
    image::RgbImage::from_pixel(80, 40, image::Rgb([43, 67, 89]))
        .save(&source)
        .unwrap();
    let original = std::fs::read(&source).unwrap();
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |a| a.document().is_some());
    let _ = app.update(Message::SetReadingLayout(true));
    let sidebar = app.sidebar.open;
    let _ = app.update(Message::DropAt {
        path: source.clone(),
        point: Some(Point::new(800., 400.)),
    });
    settle(&mut app, |a| a.document().is_some_and(|d| d.path == source));
    assert_eq!(app.tab.viewer.page_count(), 1);
    assert!(!app.tab.viewer.is_double_page() && !app.sidebar.open);
    assert_eq!(app.tab.viewer.fit(), Fit::Page);
    app.toast = None;
    let _ = app.update(Message::Save);
    assert!(app.toast.is_none() && app.jobs.pending_job.is_none());
    let _ = app.update(Message::ToggleSidebar);
    let bounds = Rectangle::new(Point::new(20.0, 158.0), Size::new(222.0, 500.0));
    let _ = app.update(Message::SidebarPagesFrame {
        size: bounds.size(),
        bounds,
        animating: false,
    });
    let _ = app.update(Message::DropAt {
        path: fixture_path(),
        point: Some(Point::new(100., 160.)),
    });
    settle(&mut app, |a| !a.document_busy());
    assert_eq!(app.tab.viewer.page_count(), 4);
    let _ = app.update(Message::Undo);
    settle(&mut app, |a| !a.document_busy());
    assert!(!app.tab.edits.dirty());
    let _ = app.update(Message::Redo);
    settle(&mut app, |a| !a.document_busy());
    assert!(app.tab.edits.dirty());
    let id = app.document().unwrap().id;
    let broken = root.join("broken.jpg");
    std::fs::write(&broken, b"invalid").unwrap();
    app.open(broken);
    settle(&mut app, |a| a.tab.opening.is_none());
    assert_eq!(app.document().unwrap().id, id);
    assert!(app.tab.edits.dirty());
    let _ = app.update(Message::Save);
    let serial = app.jobs.dialog_serial;
    let _ = app.update(Message::SaveTo {
        doc: id,
        serial,
        path: Some(source.clone()),
    });
    settle(&mut app, |a| !a.document_busy());
    assert!(app.tab.edits.dirty());
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let pdf = root.join("combined.pdf");
    let _ = app.update(Message::SaveTo {
        doc: id,
        serial,
        path: Some(pdf.clone()),
    });
    settle(&mut app, |a| !a.document_busy());
    assert_eq!(app.document().unwrap().path, pdf);
    assert!(!app.tab.edits.dirty());
    app.open(pdf.clone());
    settle(&mut app, |a| a.tab.opening.is_none());
    assert_eq!(app.tab.viewer.page_count(), 4);
    assert_eq!(app.sidebar.open, sidebar);
    assert!(app.tab.viewer.is_double_page());
    assert_eq!(std::fs::read(source).unwrap(), original);
}

#[test]
fn failed_external_drop_preserves_document_and_history() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        organizer: true,
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let bounds = Rectangle::new(Point::new(0.0, 102.0), Size::new(1360.0, 700.0));
    let _ = app.update(Message::OrganizerFrame {
        size: bounds.size(),
        bounds,
        animating: false,
    });
    let original = app.document().unwrap().id;
    let path = std::env::temp_dir().join(format!("folio-broken-drop-{}.pdf", std::process::id()));
    std::fs::write(&path, b"not a pdf").unwrap();
    let _ = app.update(Message::DropAt {
        path: path.clone(),
        point: Some(Point::new(200.0, 200.0)),
    });
    settle(&mut app, |app| !app.document_busy());
    assert_eq!(app.document().unwrap().id, original);
    assert_eq!(app.tab.viewer.page_count(), 3);
    assert!(!app.tab.edits.can_undo());
    assert!(!app.tab.edits.dirty());
    assert!(app.external_drop.target.is_none());
    assert!(matches!(app.toast.as_ref().unwrap().tone, Tone::Error));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn dialogs_block_edit_shortcuts_and_ignore_stale_results() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    app.show_dialog(dialog::Kind::Compress);
    let serial = app.jobs.dialog_serial;
    let doc = app.document().unwrap().id;
    let _ = app.key_pressed(Key::Character("r".into()), keyboard::Modifiers::COMMAND);
    assert!(!app.tab.edits.dirty());
    assert!(!app.document_busy());
    app.jobs.estimate_revision = 20;
    let _ = app.engine_event(engine::Event::RasterEstimated {
        doc,
        request: 19,
        bytes: Ok(123),
    });
    assert!(app.dialog.as_ref().unwrap().estimate.is_none());
    let _ = app.engine_event(engine::Event::RasterEstimated {
        doc,
        request: 20,
        bytes: Ok(456),
    });
    assert!(matches!(
        app.dialog.as_ref().unwrap().estimate,
        Some(Ok(456))
    ));
    let _ = app.handle(Message::DialogClose);
    let _ = app.handle(Message::DialogDestination {
        doc,
        serial,
        operation: dialog::Operation::Markdown,
        pages: None,
        path: Some(PathBuf::from("must-not-be-written.md")),
    });
    assert!(!app.document_busy());
    let end = app.dialog_motion.started + Duration::from_millis(250);
    let _ = app.handle(Message::Animate(end));
    assert!(app.dialog.is_none());
    assert!(!app.dialog_motion.is_active(end));
}

#[test]
fn document_shortcuts_route_shared_business_and_edit_actions() {
    let (app, _) = App::boot(Options::default());
    let command = keyboard::Modifiers::COMMAND;
    let command_shift = command | keyboard::Modifiers::SHIFT;

    assert!(matches!(
        app.document_shortcut(&Key::Character("o".into()), command),
        Some(Message::OpenDialog)
    ));
    assert!(matches!(
        app.document_shortcut(&Key::Character("p".into()), command),
        Some(Message::Print)
    ));
    assert!(matches!(
        app.document_shortcut(&Key::Character("e".into()), command),
        Some(Message::Export)
    ));
    assert!(matches!(
        app.document_shortcut(&Key::Character("b".into()), command),
        Some(Message::ToggleSidebar)
    ));
    assert!(matches!(
        app.document_shortcut(&Key::Character("f".into()), command),
        Some(Message::Find)
    ));
    assert!(
        app.document_shortcut(&Key::Character("f".into()), keyboard::Modifiers::default())
            .is_none()
    );
    assert!(matches!(
        app.document_shortcut(&Key::Character("s".into()), command),
        Some(Message::Save)
    ));
    assert!(matches!(
        app.document_shortcut(&Key::Character("s".into()), command_shift),
        Some(Message::SaveAs)
    ));
    assert!(matches!(
        app.document_shortcut(&Key::Character("z".into()), command),
        Some(Message::Undo)
    ));
    assert!(matches!(
        app.document_shortcut(&Key::Character("z".into()), command_shift),
        Some(Message::Redo)
    ));
    assert!(matches!(
        app.document_shortcut(&Key::Character("r".into()), command),
        Some(Message::Rotate(1))
    ));
    assert!(matches!(
        app.document_shortcut(&Key::Character("r".into()), command_shift),
        Some(Message::Rotate(-1))
    ));
}

#[test]
fn shared_document_shortcuts_keep_reader_and_organizer_behavior() {
    for mode in [ViewMode::Reader, ViewMode::Organizer] {
        let (mut app, _) = App::boot(Options {
            file: Some(fixture_path()),
            ..Options::default()
        });
        settle(&mut app, |app| app.document().is_some());
        let _ = app.update(Message::SetView(mode));

        app.more_open = true;
        let _ = app.key_pressed(Key::Character("o".into()), keyboard::Modifiers::COMMAND);
        assert!(!app.more_open);
        let _ = app.key_pressed(Key::Character("p".into()), keyboard::Modifiers::COMMAND);
        assert!(!app.document_busy());

        let _ = app.key_pressed(Key::Character("e".into()), keyboard::Modifiers::COMMAND);
        assert_eq!(app.dialog.as_ref().unwrap().kind, dialog::Kind::Export);
        app.dialog = None;

        let sidebar = app.sidebar.open;
        let _ = app.key_pressed(Key::Character("b".into()), keyboard::Modifiers::COMMAND);
        assert_eq!(app.sidebar.open, !sidebar);

        let _ = app.key_pressed(Key::Character("f".into()), keyboard::Modifiers::COMMAND);
        assert_eq!(app.tab.view_mode, ViewMode::Reader);
        assert!(app.tab.find.open);
    }
}

#[test]
fn find_shortcuts_reuse_step_messages_and_preserve_shift_direction() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let _ = app.key_pressed(Key::Named(Named::F3), keyboard::Modifiers::default());
    assert!(app.tab.find.open);

    let matches = || {
        vec![
            engine::Match {
                page: 0,
                start: 0,
                rects: vec![engine::text::Rect {
                    x0: 100.0,
                    y0: 100.0,
                    x1: 150.0,
                    y1: 112.0,
                }],
            },
            engine::Match {
                page: 0,
                start: 1,
                rects: vec![engine::text::Rect {
                    x0: 100.0,
                    y0: 300.0,
                    x1: 150.0,
                    y1: 312.0,
                }],
            },
        ]
    };
    app.tab.viewer.add_matches(matches());
    app.tab.viewer.finish_search();
    assert_eq!(app.tab.viewer.current_match(), Some(1));

    let _ = app.key_pressed(Key::Named(Named::F3), keyboard::Modifiers::default());
    assert_eq!(app.tab.viewer.current_match(), Some(2));
    let _ = app.key_pressed(Key::Named(Named::F3), keyboard::Modifiers::SHIFT);
    assert_eq!(app.tab.viewer.current_match(), Some(1));
    let _ = app.key_pressed(Key::Character("g".into()), keyboard::Modifiers::COMMAND);
    assert_eq!(app.tab.viewer.current_match(), Some(2));
    let _ = app.key_pressed(Key::Named(Named::Enter), keyboard::Modifiers::default());
    assert_eq!(app.tab.viewer.current_match(), Some(1));

    app.modifiers = keyboard::Modifiers::SHIFT;
    let _ = app.handle(Message::FindSubmit);
    assert_eq!(app.tab.viewer.current_match(), Some(2));
    app.modifiers = keyboard::Modifiers::default();
    let _ = app.handle(Message::FindSubmit);
    assert_eq!(app.tab.viewer.current_match(), Some(1));

    let _ = app.update(Message::SetView(ViewMode::Organizer));
    let _ = app.key_pressed(Key::Character("g".into()), keyboard::Modifiers::COMMAND);
    assert_eq!(app.tab.view_mode, ViewMode::Reader);
    assert_eq!(app.tab.viewer.current_match(), Some(2));
    let _ = app.update(Message::SetView(ViewMode::Organizer));
    let _ = app.key_pressed(Key::Named(Named::F3), keyboard::Modifiers::default());
    assert_eq!(app.tab.view_mode, ViewMode::Reader);
    assert_eq!(app.tab.viewer.current_match(), Some(1));
    let _ = app.update(Message::SetView(ViewMode::Organizer));
    let _ = app.key_pressed(Key::Named(Named::Enter), keyboard::Modifiers::default());
    assert_eq!(app.tab.view_mode, ViewMode::Reader);
    assert_eq!(app.tab.viewer.current_match(), Some(2));
    let _ = app.update(Message::SetView(ViewMode::Organizer));
    let _ = app.key_pressed(Key::Named(Named::Enter), keyboard::Modifiers::SHIFT);
    assert_eq!(app.tab.view_mode, ViewMode::Reader);
    assert_eq!(app.tab.viewer.current_match(), Some(1));

    let _ = app.update(Message::Escape);
    assert!(!app.tab.find.open);
    let _ = app.update(Message::SetView(ViewMode::Organizer));
    let _ = app.key_pressed(Key::Named(Named::F3), keyboard::Modifiers::default());
    assert_eq!(app.tab.view_mode, ViewMode::Reader);
    assert!(app.tab.find.open);
}

#[test]
fn context_specific_digit_shortcuts_keep_their_distinct_actions() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());

    app.tab.viewer.zoom_to(2.0, None);
    let _ = app.key_pressed(Key::Character("0".into()), keyboard::Modifiers::COMMAND);
    assert_eq!(app.tab.viewer.zoom(), 1.0);

    app.tab.viewer.set_fit(Fit::Page);
    let _ = app.key_pressed(Key::Character("1".into()), keyboard::Modifiers::COMMAND);
    assert_eq!(app.tab.viewer.fit(), Fit::Width);
    let _ = app.key_pressed(Key::Character("2".into()), keyboard::Modifiers::COMMAND);
    assert_eq!(app.tab.viewer.fit(), Fit::Page);

    let _ = app.update(Message::SetView(ViewMode::Organizer));
    app.tab.organizer.track = organizer::DEFAULT_TRACK + 40.0;
    let _ = app.key_pressed(Key::Character("0".into()), keyboard::Modifiers::COMMAND);
    assert_eq!(app.tab.organizer.track, organizer::DEFAULT_TRACK);
    let _ = app.key_pressed(Key::Character("1".into()), keyboard::Modifiers::COMMAND);
    assert_eq!(app.tab.view_mode, ViewMode::Reader);

    let _ = app.update(Message::SetView(ViewMode::Organizer));
    let _ = app.key_pressed(Key::Character("2".into()), keyboard::Modifiers::COMMAND);
    assert_eq!(app.tab.view_mode, ViewMode::Organizer);
}

#[test]
fn edits_undo_redo_and_save_through_the_app() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });
    let opened = app.document().unwrap().id;
    app.sidebar.tab = sidebar::Tab::Pages;
    settle_thumbnails(&mut app);
    seed_thumbnails(&mut app);

    let _ = app.handle(Message::Rotate(1));
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != opened)
    });
    assert!(app.tab.edits.dirty());
    assert!(app.edit_animation.is_some());
    assert_eq!(app.sidebar.tab, sidebar::Tab::Pages);
    assert!(app.tab.viewer.thumbnail(0).is_none());
    assert_thumbnail_source(&app, 1, 1);
    assert_thumbnail_source(&app, 2, 2);
    let rotated = app.document().unwrap().id;

    let _ = app.handle(Message::Undo);
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != rotated)
    });
    assert!(!app.tab.edits.dirty());

    let restored = app.document().unwrap().id;
    let _ = app.handle(Message::Redo);
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != restored)
    });
    assert!(app.tab.edits.dirty());
    app.sidebar.show(sidebar::Tab::Outline);

    let saved = std::env::temp_dir().join(format!("folio-app-save-{}.pdf", std::process::id()));
    let doc = app.document().unwrap().id;
    let serial = app.jobs.dialog_serial;
    let _ = app.handle(Message::SaveTo {
        doc,
        serial,
        path: Some(saved),
    });
    settle(&mut app, |app| {
        !app.document_busy()
            && app
                .toast
                .as_ref()
                .is_some_and(|toast| toast.text.starts_with("已保存"))
    });
    assert!(!app.tab.edits.dirty());
    assert_eq!(app.tab.viewer.page_count(), 3);
    assert_eq!(app.sidebar.tab, sidebar::Tab::Outline);

    let before_delete = app.document().unwrap().id;
    let _ = app.handle(Message::DeletePages);
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != before_delete)
    });
    assert_eq!(app.tab.viewer.page_count(), 2);
    assert!(app.edit_animation.is_some());
    assert_thumbnail_source(&app, 0, 1);
    assert_thumbnail_source(&app, 1, 2);

    let deleted = app.document().unwrap().id;
    let _ = app.handle(Message::Undo);
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != deleted)
    });
    assert_eq!(app.tab.viewer.page_count(), 3);
}

#[test]
fn raster_export_completion_clears_its_pending_job() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let doc = app.document().unwrap().id;
    let path = std::env::temp_dir().join(format!("folio-app-raster-{}.pdf", std::process::id()));
    app.jobs.pending_job = Some(PendingJob {
        request: 91,
        doc,
        kind: JobKind::Raster,
        path: path.clone(),
    });
    assert!(app.document_busy());

    let _ = app.engine_event(engine::Event::Exported { request: 91, path });

    assert!(app.jobs.pending_job.is_none());
    assert!(!app.document_busy());
    assert!(
        app.toast
            .as_ref()
            .is_some_and(|toast| toast.text.starts_with("已导出"))
    );
}

#[test]
fn saves_are_blocked_while_another_document_is_opening() {
    let root = std::env::temp_dir().join(format!("folio-app-saving-open-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("document.pdf");
    std::fs::copy(fixture_path(), &path).unwrap();
    let original = std::fs::read(&path).unwrap();
    let (mut app, _) = App::boot(Options {
        file: Some(path.clone()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let opened = app.document().unwrap().id;
    let _ = app.handle(Message::Rotate(1));
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != opened)
    });
    assert!(app.tab.edits.dirty());
    app.tab.opening = Some(Opening {
        request: u64::MAX,
        path: root.join("opening.pdf"),
    });

    let _ = app.handle(Message::WindowAction(WindowAction::Close));
    assert!(app.jobs.leave_action.is_none());
    assert!(!app.jobs.leave_after_save);
    let _ = app.handle(Message::Save);
    let _ = app.handle(Message::SaveTo {
        doc: app.document().unwrap().id,
        serial: app.jobs.dialog_serial,
        path: Some(root.join("save-as.pdf")),
    });

    assert!(app.jobs.pending_job.is_none());
    assert!(!app.document_busy());
    assert!(app.tab.edits.dirty());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(!root.join("save-as.pdf").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(windows)]
fn failed_save_keeps_edits_history_and_busy_recovery() {
    use std::os::windows::fs::OpenOptionsExt;

    let root = std::env::temp_dir().join(format!("folio-app-save-failure-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("document.pdf");
    std::fs::copy(fixture_path(), &path).unwrap();
    let original = std::fs::read(&path).unwrap();
    let (mut app, _) = App::boot(Options {
        file: Some(path.clone()),
        ..Options::default()
    });
    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });
    let opened = app.document().unwrap().id;
    let _ = app.handle(Message::Rotate(1));
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != opened)
    });
    let edited = app.document().unwrap().clone();
    let state = app.tab.edits.current().clone();
    assert!(app.tab.edits.can_undo());

    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    let _ = app.handle(Message::Save);
    assert!(app.document_busy());
    settle(&mut app, |app| {
        !app.document_busy()
            && app
                .toast
                .as_ref()
                .is_some_and(|toast| toast.text.starts_with("保存失败"))
    });
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(app.document().unwrap().id, edited.id);
    assert_eq!(app.tab.edits.current(), &state);
    assert!(app.tab.edits.dirty());
    assert!(app.tab.edits.can_undo());
    assert!(!app.tab.edits.can_redo());

    drop(lock);
    let _ = app.handle(Message::Save);
    settle(&mut app, |app| {
        !app.document_busy()
            && app
                .toast
                .as_ref()
                .is_some_and(|toast| toast.text.starts_with("已保存"))
    });
    assert!(!app.tab.edits.dirty());
    assert!(!app.tab.edits.can_undo());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn baseline_deleting_current_reader_page_resets_to_first_survivor_and_undo_keeps_it() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });
    let _ = app.update(Message::GoTo(1));
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    assert_eq!(app.viewer_source(1), 1);

    let before_delete = app.document().unwrap().id;
    let _ = app.update(Message::DeletePages);
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != before_delete)
    });
    assert_eq!(app.tab.order.as_sources(), &[0, 2]);
    assert_eq!(app.tab.viewer.current_page(), 0);
    assert_eq!(app.viewer_source(0), 0);
    assert_eq!(app.tab.page_input, "1");

    let before_undo = app.document().unwrap().id;
    let _ = app.update(Message::Undo);
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != before_undo)
    });
    assert_eq!(app.tab.order.as_sources(), &[0, 1, 2]);
    assert_eq!(app.tab.viewer.current_page(), 0);
    assert_eq!(app.viewer_source(0), 0);
    assert_eq!(app.tab.page_input, "1");
}

#[test]
fn stale_document_scoped_events_do_not_change_the_current_document() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let current = app.document().unwrap().id;
    let stale = current + 1;
    let cache = app.tab.viewer.cache_report();
    let matches = app.tab.viewer.match_count();
    app.tab.find.searching = true;
    app.show_dialog(dialog::Kind::Compress);
    app.jobs.estimate_revision = 7;
    app.jobs.pending_edit = Some(PendingEdit {
        request: 77,
        doc: current,
        imported: false,
        previous: app.tab.edits.clone(),
        animation: None,
        focus: None,
        selection: Vec::new(),
        after_expand_note: None,
    });

    let _ = app.engine_event(engine::Event::Thumbnail {
        doc: stale,
        page: 0,
        bitmap: engine::Bitmap {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        },
    });
    let _ = app.engine_event(engine::Event::Text {
        doc: stale,
        page: 0,
        text: Arc::new(engine::PageText::default()),
    });
    let _ = app.engine_event(engine::Event::Matches {
        doc: stale,
        search: app.tab.find.id,
        matches: vec![engine::Match {
            page: 0,
            start: 0,
            rects: Vec::new(),
        }],
    });
    let _ = app.engine_event(engine::Event::SearchDone {
        doc: stale,
        search: app.tab.find.id,
        capped: false,
    });
    let _ = app.engine_event(engine::Event::RasterEstimated {
        doc: stale,
        request: app.jobs.estimate_revision,
        bytes: Ok(123),
    });
    let _ = app.engine_event(engine::Event::EditFailed {
        request: 78,
        doc: stale,
        error: "late failure".into(),
    });

    assert_eq!(app.document().unwrap().id, current);
    assert_eq!(app.tab.viewer.cache_report(), cache);
    assert_eq!(app.tab.viewer.match_count(), matches);
    assert!(app.tab.find.searching);
    assert!(app.dialog.as_ref().unwrap().estimate.is_none());
    assert!(app.document_busy());
    assert_eq!(app.jobs.pending_edit.as_ref().unwrap().request, 77);
}

#[test]
fn stale_unscoped_open_and_job_events_cannot_take_over_newer_work() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let current = app.document().unwrap().id;
    let requested = PathBuf::from("new-request.pdf");
    app.tab.opening = Some(Opening {
        request: 10,
        path: requested.clone(),
    });
    let _ = app.engine_event(engine::Event::Opened {
        request: 9,
        info: Arc::new(engine::DocInfo {
            id: current + 1,
            path: PathBuf::from("late-old-request.pdf"),
            title: String::new(),
            pages: vec![engine::PageSize {
                width: 612.0,
                height: 792.0,
            }],
            outline: Vec::new(),
        }),
    });
    assert_eq!(
        app.tab
            .opening
            .as_ref()
            .map(|opening| opening.path.as_path()),
        Some(requested.as_path())
    );
    assert_eq!(app.document().unwrap().id, current);

    app.jobs.pending_job = Some(PendingJob {
        request: 20,
        doc: current,
        kind: engine::JobKind::Export,
        path: PathBuf::from("current.md"),
    });
    let _ = app.engine_event(engine::Event::Exported {
        request: 19,
        path: PathBuf::from("late.md"),
    });
    assert!(app.document_busy());
    assert_eq!(app.jobs.pending_job.as_ref().unwrap().request, 20);

    app.jobs.leave_action = Some(LeaveAction::Close);
    app.jobs.leave_after_save = true;
    let _ = app.engine_event(engine::Event::JobFailed {
        request: 18,
        kind: engine::JobKind::Save,
        error: "late failure".into(),
    });
    assert!(app.document_busy());
    assert!(app.jobs.leave_action.is_some());
    assert!(app.jobs.leave_after_save);
}

#[test]
fn stale_edit_failure_cannot_roll_back_a_retry() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let opened = app.document().unwrap().id;
    let attempt = |app: &mut App, request| {
        let previous = app.tab.edits.clone();
        let mut next = previous.current().clone();
        next.rotate_slots(&[0], 1);
        app.tab.edits.commit(next);
        app.jobs.pending_edit = Some(PendingEdit {
            request,
            doc: opened,
            imported: false,
            previous,
            animation: None,
            focus: None,
            selection: Vec::new(),
            after_expand_note: None,
        });
    };

    attempt(&mut app, 101);
    let _ = app.engine_event(engine::Event::EditFailed {
        request: 101,
        doc: opened,
        error: "first attempt failed".into(),
    });
    assert!(!app.document_busy());
    assert!(!app.tab.edits.dirty());

    attempt(&mut app, 102);
    let _ = app.engine_event(engine::Event::EditFailed {
        request: 101,
        doc: opened,
        error: "duplicate old failure".into(),
    });
    assert_eq!(app.jobs.pending_edit.as_ref().unwrap().request, 102);
    assert!(app.document_busy());
    assert!(app.tab.edits.dirty());
}

#[test]
fn wrong_edit_event_family_cannot_complete_the_pending_owner() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let info = app.document().unwrap().clone();
    let order = app.tab.order.as_sources().to_vec();
    app.jobs.pending_edit = Some(PendingEdit {
        request: 51,
        doc: info.id,
        imported: false,
        previous: app.tab.edits.clone(),
        animation: None,
        focus: None,
        selection: Vec::new(),
        after_expand_note: None,
    });

    let _ = app.engine_event(engine::Event::Imported {
        request: 51,
        info: info.clone(),
        first_source: 0,
        count: 1,
        slot: 0,
    });
    assert_eq!(app.jobs.pending_edit.as_ref().unwrap().request, 51);
    assert_eq!(app.tab.order.as_sources(), order);

    app.jobs.pending_edit.as_mut().unwrap().imported = true;
    let _ = app.engine_event(engine::Event::Edited {
        request: 51,
        info: info.clone(),
    });
    let _ = app.engine_event(engine::Event::EditFailed {
        request: 51,
        doc: info.id + 1,
        error: "wrong document".into(),
    });
    assert_eq!(app.jobs.pending_edit.as_ref().unwrap().request, 51);
    assert!(app.document_busy());
    assert_eq!(app.tab.order.as_sources(), order);
}

#[test]
fn stale_file_picker_results_cannot_target_a_new_document() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let old_doc = app.document().unwrap().id;
    let old_serial = app.jobs.dialog_serial;
    let root = std::env::temp_dir().join(format!("folio-stale-picker-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let saved = root.join("stale-save.pdf");
    let extracted = root.join("stale-extract.pdf");
    let second = root.join("second-doc.pdf");
    std::fs::copy(fixture_path(), &second).unwrap();

    let _ = app.handle(Message::Open(Some(second)));
    settle(&mut app, |app| {
        app.tab.opening.is_none() && app.document().is_some_and(|doc| doc.id != old_doc)
    });
    let _ = app.handle(Message::SaveTo {
        doc: old_doc,
        serial: old_serial,
        path: Some(saved.clone()),
    });
    let _ = app.handle(Message::ExtractTo {
        doc: old_doc,
        serial: old_serial,
        path: Some(extracted.clone()),
        pages: vec![0],
    });
    let _ = app.handle(Message::PrintTarget {
        doc: old_doc,
        serial: old_serial,
        target: Once::new(Err("late picker".into())),
    });
    let _ = app.handle(Message::SaveTo {
        doc: app.document().unwrap().id,
        serial: app.jobs.dialog_serial + 1,
        path: Some(saved.clone()),
    });

    assert!(app.jobs.pending_job.is_none());
    assert!(!app.document_busy());
    assert!(!saved.exists());
    assert!(!extracted.exists());
    assert!(
        app.toast
            .as_ref()
            .is_none_or(|toast| !toast.text.contains("late picker"))
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn edit_animation_maps_rotation_and_deleted_slots() {
    let previous = EditState::identity(5);
    let mut rotated = previous.clone();
    rotated.rotate_slots(&[1], 3);
    let (kind, changes) = edit_changes(&previous, &rotated);
    assert_eq!(kind, EditKind::Rotate);
    assert_eq!(changes, [(1, Some(1), -1)]);

    let mut deleted = previous.clone();
    deleted.delete_slots(&[1, 3]);
    let (kind, changes) = edit_changes(&previous, &deleted);
    assert_eq!(kind, EditKind::Delete);
    assert_eq!(changes, [(1, None, 0), (3, None, 0)]);

    let pages = changes
        .into_iter()
        .map(|(from_slot, to_slot, turns)| PageEditAnimation {
            source: from_slot,
            old_rotation: 0,
            old_crop: crate::engine::NormalizedCrop::FULL,
            old_page_points: Size::new(612.0, 792.0),
            from_slot,
            to_slot,
            turns,
            snapshot: PageSnapshot {
                rect: Rectangle::new(Point::ORIGIN, Size::new(100.0, 140.0)),
                size: engine::PageSize {
                    width: 612.0,
                    height: 792.0,
                },
                thumbnail: None,
                tiles: Vec::new(),
            },
        })
        .collect();
    let reader_rects: Vec<_> = (0..5)
        .map(|slot| {
            Rectangle::new(
                Point::new(0.0, slot as f32 * 200.0),
                Size::new(100.0, 140.0),
            )
        })
        .collect();
    let mut animation = EditAnimation::new(kind, pages, 5, 0.0, Vec::new(), reader_rects.clone());
    assert_eq!(animation.previous_slot(0), Some(0));
    assert_eq!(animation.previous_slot(1), Some(2));
    assert_eq!(animation.previous_slot(2), Some(4));
    assert_eq!(animation.previous_slot(3), None);

    let target = Rectangle::new(Point::new(0.0, 400.0), Size::new(100.0, 140.0));
    assert_eq!(animation.reader_rect(2, target), reader_rects[4]);
    animation.restart();
    animation.advance(animation.progress.started + Duration::from_millis(120));
    assert_eq!(animation.reader_rect(2, target).y, 600.0);
    animation.advance(animation.progress.started + Duration::from_millis(240));
    assert_eq!(animation.reader_rect(2, target), target);

    let mut rotation = EditAnimation::new(
        EditKind::Rotate,
        Vec::new(),
        5,
        0.0,
        Vec::new(),
        reader_rects,
    );
    rotation.restart();
    rotation.advance(rotation.progress.started + Duration::from_millis(180));
    assert_eq!(rotation.reader_rect(1, target).y, 300.0);
}

#[test]
fn window_border_uses_colorref_channel_order() {
    assert_eq!(
        native_window::window_border_color(Palette::DARK),
        0x0045_4342
    );
    assert_eq!(
        native_window::window_border_color(Palette::LIGHT),
        0x00cd_c9c9
    );
}

#[test]
fn animation_frame_demand_ends_after_the_final_frame() {
    let (mut app, _) = App::boot(Options::default());
    let now = Instant::now();
    assert!(!app.needs_animation_frames(now));

    app.show_dialog(dialog::Kind::Settings);
    let now = app.dialog_motion.started;
    assert!(app.needs_animation_frames(now));
    let _ = app.handle(Message::Animate(now));
    assert!(app.needs_animation_frames(now + Duration::from_millis(199)));
    let _ = app.handle(Message::Animate(now + Duration::from_millis(200)));
    assert_eq!(app.dialog_motion.value, 1.0);
    assert!(!app.needs_animation_frames(now + Duration::from_millis(200)));

    let _ = app.handle(Message::ToolbarHover {
        control: ToolbarControl::Open,
        hovered: true,
    });
    let now = app.hover.amount.started;
    assert!(app.needs_animation_frames(now + Duration::from_millis(119)));
    let _ = app.handle(Message::Animate(now + Duration::from_millis(120)));
    assert_eq!(app.toolbar_hover(ToolbarControl::Open), 1.0);
    assert!(!app.hover.amount.is_active(now + Duration::from_millis(120)));
}

#[test]
fn local_animation_flags_keep_frames_subscribed_until_cleared() {
    let (mut app, _) = App::boot(Options::default());
    let now = Instant::now();

    app.sidebar_animating = true;
    assert!(app.needs_animation_frames(now));
    app.sidebar_animating = false;
    assert!(!app.needs_animation_frames(now));

    app.organizer_animating = true;
    assert!(app.needs_animation_frames(now));
    app.organizer_animating = false;
    assert!(!app.needs_animation_frames(now));
}

#[test]
fn presentation_repeated_sync_keeps_the_wanted_request_stable() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });

    let _ = app.start_presentation(false);
    let _ = app.update(Message::Viewer(Interaction::PresentationStep(1)));
    let before_sync = app.tab.last_wanted.as_ref().map(|(_, wanted)| {
        (
            wanted.received,
            wanted.tiles.clone(),
            wanted.texts.clone(),
            wanted.thumbnails.clone(),
        )
    });
    app.sync();
    assert_eq!(
        app.tab.last_wanted.as_ref().map(|(_, wanted)| {
            (
                wanted.received,
                wanted.tiles.clone(),
                wanted.texts.clone(),
                wanted.thumbnails.clone(),
            )
        }),
        before_sync
    );
}

#[test]
fn toolbar_hover_animates_only_the_active_control() {
    let (mut app, _) = App::boot(Options::default());
    let _ = app.handle(Message::ToolbarHover {
        control: ToolbarControl::Open,
        hovered: true,
    });

    let now = Instant::now();
    let _ = app.handle(Message::Animate(now + Duration::from_millis(60)));

    assert!(app.toolbar_hover(ToolbarControl::Open) > 0.0);
    assert!(app.toolbar_hover(ToolbarControl::Open) < 1.0);
    assert_eq!(app.toolbar_hover(ToolbarControl::Search), 0.0);

    let _ = app.handle(Message::ToolbarHover {
        control: ToolbarControl::Open,
        hovered: false,
    });
    let _ = app.handle(Message::Animate(now + Duration::from_millis(180)));

    assert_eq!(app.toolbar_hover(ToolbarControl::Open), 0.0);
}

#[cfg(windows)]
#[test]
fn native_frame_hit_testing_only_resizes_normal_windows() {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
        HTTOPRIGHT,
    };

    let rect = RECT {
        left: 100,
        top: 100,
        right: 900,
        bottom: 700,
    };
    let hit =
        |x, y, scale: f32| native_window::frame_hit_test(rect, POINT { x, y }, scale, false, false);

    assert_eq!(hit(500, 110, 1.0), HTCLIENT);
    assert_eq!(hit(500, 100, 1.0), HTTOP);
    assert_eq!(hit(101, 400, 1.0), HTLEFT);
    assert_eq!(hit(899, 400, 1.0), HTRIGHT);
    assert_eq!(hit(500, 699, 1.0), HTBOTTOM);
    assert_eq!(hit(101, 101, 1.0), HTTOPLEFT);
    assert_eq!(hit(110, 105, 1.0), HTTOPLEFT);
    assert_eq!(hit(899, 101, 1.0), HTTOPRIGHT);
    assert_eq!(hit(101, 699, 1.0), HTBOTTOMLEFT);
    assert_eq!(hit(899, 699, 1.0), HTBOTTOMRIGHT);
    assert_eq!(hit(500, 400, 1.0), HTCLIENT);

    for scale in [1.25_f32, 1.5, 2.0] {
        let edge = (6.0 * scale).round() as i32;
        assert_eq!(hit(100 + edge - 1, 400, scale), HTLEFT);
        assert_eq!(hit(100 + edge + 1, 400, scale), HTCLIENT);
        assert_eq!(hit(500, 100 + edge - 1, scale), HTTOP);
        assert_eq!(hit(500, 100 + edge + 1, scale), HTCLIENT);
        for (maximized, presenting) in [(true, false), (false, true), (true, true)] {
            assert_eq!(
                native_window::frame_hit_test(
                    rect,
                    POINT { x: 101, y: 101 },
                    scale,
                    maximized,
                    presenting,
                ),
                HTCLIENT
            );
        }
    }
}

#[test]
fn maximize_icon_changes_only_from_system_state() {
    let (mut app, _) = App::boot(Options::default());
    app.window_maximized = false;

    let _ = app.update(Message::WindowAction(WindowAction::Maximize));
    assert!(!app.window_maximized);

    let _ = app.update(Message::WindowMaximized {
        revision: 0,
        maximized: true,
    });
    assert!(app.window_maximized);

    let _ = app.update(Message::WindowSize(Size::new(1200.0, 800.0)));
    assert!(app.window_maximized);

    let _ = app.update(Message::WindowMaximized {
        revision: 0,
        maximized: false,
    });
    assert!(app.window_maximized);

    let _ = app.update(Message::WindowMaximized {
        revision: 1,
        maximized: false,
    });
    assert!(!app.window_maximized);

    let _ = app.update(Message::WindowSize(Size::new(1200.0, 800.0)));
    let _ = app.update(Message::WindowMaximized {
        revision: 1,
        maximized: true,
    });
    let _ = app.update(Message::WindowMaximized {
        revision: 2,
        maximized: true,
    });
    assert!(app.window_maximized);

    let _ = app.update(Message::WindowSize(Size::new(1200.0, 800.0)));
    let _ = app.update(Message::WindowMaximized {
        revision: 2,
        maximized: false,
    });
    let _ = app.update(Message::WindowMaximized {
        revision: 3,
        maximized: false,
    });
    assert!(!app.window_maximized);
}

#[test]
fn shows_a_document_given_at_start_up() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        page: Some(2),
        ..Options::default()
    });

    // There is no window, so no layout: the view is the size assumed.
    assert_eq!(
        app.tab.viewer.viewport(),
        ui::page_view_size_for(
            app.chrome_style,
            WINDOW,
            app.motion.sidebar.value,
            app.sidebar.width
        )
    );
    assert!(app.tab.opening.is_some());

    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });

    assert!(app.tab.opening.is_none());
    assert_eq!(app.title(), "Sample Document — FFPDF");
    assert_eq!(app.tab.viewer.current_page(), 1);
    assert_eq!(app.tab.page_input, "2");
    assert_eq!(app.sidebar.tab, sidebar::Tab::Pages);
}

#[test]
fn leaving_pages_clears_its_animation_demand() {
    let (mut app, _) = App::boot(Options::default());
    app.sidebar_animating = true;

    let _ = app.update(Message::ShowTab(sidebar::Tab::Outline));

    assert!(!app.sidebar_animating);
}

#[test]
fn opens_another_document_over_the_first() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });

    settle(&mut app, |app| app.document().is_some());

    let first = app.document().map(|doc| doc.id);

    app.tab.viewer.go_to_page(2);
    app.sidebar.show(sidebar::Tab::Outline);

    let second = std::env::temp_dir().join(format!("folio-open-second-{}.pdf", std::process::id()));
    std::fs::copy(fixture_path(), &second).unwrap();
    let _ = app.update(Message::Open(Some(second.clone())));

    settle(&mut app, |app| {
        app.tab.opening.is_none()
            && app.document().is_some_and(|doc| Some(doc.id) != first)
            && app.tab.viewer.is_complete()
    });

    // New tab starts from the top and whole.
    assert_eq!(app.tab.viewer.current_page(), 0);
    assert!(app.tab.opening.is_none());
    assert_eq!(app.sidebar.tab, sidebar::Tab::Pages);
    let _ = std::fs::remove_file(second);
}

#[test]
fn failed_replacement_keeps_the_previous_document_editable_and_savable() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });

    let opened = app.document().unwrap().id;
    let _ = app.handle(Message::Rotate(1));
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != opened)
    });
    let previous = app.document().unwrap().clone();
    assert!(app.tab.edits.dirty());
    assert!(app.tab.edits.can_undo());

    let missing = std::env::temp_dir().join(format!(
        "folio-app-failed-switch-{}-missing.pdf",
        std::process::id()
    ));
    let _ = app.update(Message::Open(Some(missing.clone())));
    settle(&mut app, |app| {
        app.tab.opening.is_none()
            && app
                .toast
                .as_ref()
                .is_some_and(|toast| toast.text.starts_with("无法打开"))
    });

    let current = app.document().unwrap();
    assert_eq!(current.id, previous.id);
    assert_eq!(current.path, previous.path);
    assert_eq!(app.tab_slots.len(), 1);
    assert!(app.tab.edits.dirty());
    assert!(app.tab.edits.can_undo());
    assert!(!app.document_busy());
    assert!(app.jobs.pending_edit.is_none());

    let saved = std::env::temp_dir().join(format!(
        "folio-app-failed-switch-{}-saved.pdf",
        std::process::id()
    ));
    let _ = app.handle(Message::SaveTo {
        doc: previous.id,
        serial: app.jobs.dialog_serial,
        path: Some(saved.clone()),
    });
    settle(&mut app, |app| {
        !app.document_busy()
            && app
                .toast
                .as_ref()
                .is_some_and(|toast| toast.text.starts_with("已保存"))
    });
    assert!(saved.is_file());
    assert!(!app.tab.edits.dirty());

    let before_rotate = app.document().unwrap().id;
    let _ = app.handle(Message::Rotate(1));
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != before_rotate)
    });
    assert!(app.tab.edits.dirty());
    let replacement = app.document().unwrap().id;

    let _ = app.update(Message::Open(Some(fixture_path())));
    settle(&mut app, |app| {
        app.tab.opening.is_none()
            && app
                .document()
                .is_some_and(|doc| doc.id != replacement && doc.path == fixture_path())
            && app.tab.viewer.is_complete()
    });
    assert_eq!(app.tab_slots.len(), 2);
    assert!(!app.tab.edits.dirty());
    assert!(!app.tab.edits.can_undo());
    assert!(!app.document_busy());
    let _ = std::fs::remove_file(saved);

    let before_edit = app.document().unwrap().id;
    let _ = app.handle(Message::Rotate(1));
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != before_edit)
    });
    assert!(app.tab.edits.dirty());
}

#[test]
fn organizer_drag_previews_order_and_commits_once_on_release() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });

    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });
    let opened = app.document().unwrap().id;
    settle_thumbnails(&mut app);
    let _ = app.update(Message::SetView(ViewMode::Organizer));
    seed_thumbnails(&mut app);

    for (source, slot) in [(0, 2), (0, 1)] {
        let _ = app.update(Message::OrganizerDrag {
            source,
            slot,
            scroll: 0.0,
            clone: false,
            commit: false,
        });
        assert_eq!(app.document().unwrap().id, opened);
        assert_eq!(app.tab.edits.current().order.as_sources(), &[0, 1, 2]);
        assert!(!app.document_busy());
        for page in 0..3 {
            assert!(app.tab.viewer.thumbnail(page).is_some());
        }
    }
    assert_eq!(app.tab.order.as_sources(), &[1, 0, 2]);

    let _ = app.update(Message::OrganizerClicked {
        slot: 1,
        modifiers: keyboard::Modifiers::default(),
        double_click: true,
    });
    assert_eq!(app.tab.view_mode, ViewMode::Reader);
    assert_eq!(app.tab.viewer.current_page(), 0);
    assert_eq!(app.viewer_source(0), 0);
    assert_eq!(app.tab.viewer_order.as_sources(), &[0, 1, 2]);
    assert_eq!(app.tab.edits.current().order.as_sources(), &[0, 1, 2]);
    assert_eq!(app.tab.order.as_sources(), &[1, 0, 2]);
    let _ = app.update(Message::SetView(ViewMode::Organizer));

    let _ = app.update(Message::OrganizerDrag {
        source: 0,
        slot: 1,
        scroll: 0.0,
        clone: false,
        commit: true,
    });
    assert!(app.document_busy());
    assert_eq!(app.tab.edits.current().order.as_sources(), &[1, 0, 2]);

    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != opened)
    });
    assert_eq!(app.tab.viewer.page_count(), 3);
    for (slot, source) in [(0, 1), (1, 0), (2, 2)] {
        assert_thumbnail_source(&app, slot, source);
    }
    assert!(
        app.tab
            .viewer
            .wanted_thumbnails(&[0, 1, 2])
            .thumbnails
            .is_empty()
    );
}

#[test]
fn sidebar_drag_previews_order_and_commits_once_on_release() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });

    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });
    let opened = app.document().unwrap().id;
    settle_thumbnails(&mut app);
    seed_thumbnails(&mut app);

    for (source, slot) in [(0, 2), (0, 1)] {
        let _ = app.update(Message::SidebarPageDrag {
            source,
            slot,
            scroll: 0.0,
            clone: false,
            commit: false,
        });
        assert_eq!(app.document().unwrap().id, opened);
        assert_eq!(app.tab.edits.current().order.as_sources(), &[0, 1, 2]);
        assert!(!app.document_busy());
        for page in 0..3 {
            assert!(app.tab.viewer.thumbnail(page).is_some());
        }
    }
    assert_eq!(app.tab.order.as_sources(), &[1, 0, 2]);

    let _ = app.update(Message::SidebarPageDrag {
        source: 0,
        slot: 1,
        scroll: 0.0,
        clone: false,
        commit: true,
    });
    assert!(app.document_busy());
    assert_eq!(app.tab.edits.current().order.as_sources(), &[1, 0, 2]);

    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != opened)
    });
    assert_eq!(app.tab.viewer.page_count(), 3);
    for (slot, source) in [(0, 1), (1, 0), (2, 2)] {
        assert_thumbnail_source(&app, slot, source);
    }
    assert!(
        app.tab
            .viewer
            .wanted_thumbnails(&[0, 1, 2])
            .thumbnails
            .is_empty()
    );
}

#[test]
fn chained_edits_keep_source_identity_for_selection_and_navigation() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });

    settle(&mut app, |app| {
        app.document().is_some() && app.tab.viewer.is_complete()
    });
    settle_thumbnails(&mut app);
    seed_thumbnails(&mut app);
    let _ = app.update(Message::SetView(ViewMode::Organizer));

    let before_reorder = app.document().unwrap().id;
    let _ = app.update(Message::OrganizerDrag {
        source: 0,
        slot: 2,
        scroll: 0.0,
        clone: false,
        commit: true,
    });
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != before_reorder)
    });
    assert_eq!(app.tab.order.as_sources(), &[1, 2, 0]);

    let before_delete = app.document().unwrap().id;
    let _ = app.update(Message::DeletePages);
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != before_delete)
    });
    assert_eq!(app.tab.order.as_sources(), &[1, 2]);
    assert_eq!(app.tab.viewer.page_count(), 2);

    let _ = app.update(Message::OrganizerClicked {
        slot: 0,
        modifiers: keyboard::Modifiers::default(),
        double_click: true,
    });
    assert_eq!(app.tab.viewer.current_page(), 0);
    let _ = app.update(Message::SetView(ViewMode::Organizer));

    let before_second_reorder = app.document().unwrap().id;
    let _ = app.update(Message::OrganizerDrag {
        source: 2,
        slot: 0,
        scroll: 0.0,
        clone: false,
        commit: true,
    });
    settle(&mut app, |app| {
        !app.document_busy()
            && app
                .document()
                .is_some_and(|doc| doc.id != before_second_reorder)
    });
    assert_eq!(app.tab.order.as_sources(), &[2, 1]);
    let _ = app.update(Message::OrganizerClicked {
        slot: 0,
        modifiers: keyboard::Modifiers::default(),
        double_click: false,
    });
    assert_eq!(app.target_slots(), [0]);
    assert_thumbnail_source(&app, 0, 2);
    assert_thumbnail_source(&app, 1, 1);

    let _ = app.update(Message::SidebarPageClicked { source: 2 });
    assert_eq!(app.tab.viewer.current_page(), 0);

    let before_undo = app.document().unwrap().id;
    let _ = app.update(Message::Undo);
    assert!(app.document_busy());
    assert_eq!(app.tab.viewer_order.as_sources(), &[2, 1]);
    assert_eq!(app.tab.edits.current().order.as_sources(), &[1, 2]);
    assert_eq!(app.viewer_source(0), 2);
    assert_eq!(app.viewer_slot(1), Some(1));
    assert_eq!(app.edit_slot(1), Some(0));
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != before_undo)
    });
    assert_eq!(app.tab.order.as_sources(), &[1, 2]);
    assert_eq!(app.tab.viewer.current_page(), 1);

    let before_redo = app.document().unwrap().id;
    let _ = app.update(Message::Redo);
    settle(&mut app, |app| {
        !app.document_busy() && app.document().is_some_and(|doc| doc.id != before_redo)
    });
    assert_eq!(app.tab.order.as_sources(), &[2, 1]);
    assert_eq!(app.tab.viewer.current_page(), 0);
}

#[test]
fn reports_a_file_it_cannot_open() {
    let (mut app, _) = App::boot(Options {
        file: Some(PathBuf::from("no-such-file.pdf")),
        ..Options::default()
    });

    settle(&mut app, |app| app.toast.is_some());

    let toast = app.toast.as_ref().unwrap();

    assert_eq!(toast.tone, Tone::Error);
    assert!(toast.text.starts_with("无法打开 no-such-file.pdf。"));
    assert!(app.document().is_none() && app.tab.opening.is_none());
}

#[test]
fn follows_a_link_to_its_place() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });

    settle(&mut app, |app| app.document().is_some());

    // The second paragraph of the first page is a link to a heading 52pt
    // down the second. Because 52pt is already in the upper portion of the
    // viewport, the jump keeps the page top intact instead of clipping it.
    let link = |app: &App| on_screen(&app.tab.viewer, 0, 100.0, 188.0);

    settle(&mut app, |app| app.tab.viewer.link_at(link(app)).is_some());

    let at = link(&app);
    let _ = app.update(Message::Viewer(Interaction::Clicked { at }));
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);

    assert_eq!(app.tab.viewer.current_page(), 1);
    assert_eq!(app.tab.page_input, "2");

    let page_top = on_screen(&app.tab.viewer, 1, 0.0, 0.0);
    let place = on_screen(&app.tab.viewer, 1, 0.0, 52.0);
    assert!(page_top.y > 0.0 && page_top.y < 30.0, "{page_top:?}");
    assert!(place.y > page_top.y && place.y < 260.0, "{place:?}");

    // A deep anchor further down a tall page still scrolls directly to it.
    app.follow(Target::Page {
        page: 1,
        top: Some(500.0),
    });
    settle_scroll(&mut app);
    let deep = on_screen(&app.tab.viewer, 1, 0.0, 500.0);
    assert!(deep.y > 0.0 && deep.y < 30.0, "{deep:?}");

    app.tab.viewer.select_all();
    assert!(app.tab.viewer.selection().is_some());
    app.follow(Target::Page {
        page: 1,
        top: Some(52.0),
    });
    assert!(app.tab.viewer.selection().is_none());
}

#[test]
fn opens_no_link_but_to_the_web() {
    let (mut app, _) = App::boot(Options::default());

    app.follow(Target::Uri("file:///C:/Windows/System32/calc.exe".into()));

    let toast = app.toast.as_ref().unwrap();

    assert_eq!(toast.tone, Tone::Error);
    assert!(toast.text.contains("网页"), "{}", toast.text);
}

#[test]
fn finds_as_the_query_is_typed() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });

    settle(&mut app, |app| app.document().is_some());

    let _ = app.update(Message::Find);

    for query in ["p", "pa", "paragraph"] {
        let _ = app.update(Message::FindInput(query.into()));
    }

    settle(&mut app, |app| !app.tab.find.searching);

    assert_eq!(app.tab.viewer.match_count(), 2);
    assert_eq!(app.tab.viewer.current_match(), Some(1));
}

#[test]
fn sidebar_resize_clamps_cancels_on_escape_and_resets() {
    let (mut app, _) = App::boot(Options::default());
    app.sidebar.open = true;
    app.motion.sidebar.value = 1.0;
    app.motion.sidebar.target = 1.0;
    app.tab.find.open = true;
    let initial_viewport = ui::page_view_size_for(app.chrome_style, WINDOW, 1.0, None);
    app.tab.viewer.set_viewport(initial_viewport);

    // Preview widens sidebar and narrows reader viewport.
    let _ = app.update(Message::SidebarResize(sidebar::Resize::Begin));
    assert!(app.sidebar_resizing());
    let _ = app.update(Message::SidebarResize(sidebar::Resize::Preview(400.0)));
    assert_eq!(app.sidebar.width, Some(400.0));
    assert_eq!(
        app.tab.viewer.viewport(),
        ui::page_view_size_for(app.chrome_style, WINDOW, 1.0, Some(400.0))
    );
    assert!(app.tab.viewer.viewport().width < initial_viewport.width);

    // Escape cancels the resize and restores width without closing find bar.
    let _ = app.update(Message::Escape);
    assert!(!app.sidebar_resizing());
    assert_eq!(app.sidebar.width, None);
    assert_eq!(app.tab.viewer.viewport(), initial_viewport);
    assert!(app.tab.find.open);

    // Commit clamps to 45% of window width.
    let _ = app.update(Message::SidebarResize(sidebar::Resize::Begin));
    let _ = app.update(Message::SidebarResize(sidebar::Resize::Commit(9999.0)));
    assert!(!app.sidebar_resizing());
    assert_eq!(
        app.sidebar.width,
        Some((WINDOW.width * theme::SIDEBAR_MAX_RATIO).round())
    );

    // Shrinking window clamps effective width without erasing user preference.
    let _ = app.update(Message::WindowSize(Size::new(800.0, 700.0)));
    assert_eq!(
        theme::effective_sidebar_width(app.window_size.width, app.sidebar.width),
        800.0 * theme::SIDEBAR_MAX_RATIO
    );
    let _ = app.update(Message::WindowSize(WINDOW));
    assert_eq!(
        theme::effective_sidebar_width(app.window_size.width, app.sidebar.width),
        (WINDOW.width * theme::SIDEBAR_MAX_RATIO).round()
    );

    // Dragging back near minimum snaps back to responsive default (None).
    let _ = app.update(Message::SidebarResize(sidebar::Resize::Commit(
        theme::SIDEBAR_WIDTH + 0.5,
    )));
    assert_eq!(app.sidebar.width, None);
    assert_eq!(app.tab.viewer.viewport(), initial_viewport);

    // Reset restores default width from a widened state.
    let _ = app.update(Message::SidebarResize(sidebar::Resize::Commit(380.0)));
    assert_eq!(app.sidebar.width, Some(380.0));
    let _ = app.update(Message::SidebarResize(sidebar::Resize::Reset));
    assert_eq!(app.sidebar.width, None);
    assert_eq!(app.tab.viewer.viewport(), initial_viewport);
}

#[test]
fn reader_up_and_down_arrows_step_whole_pages_in_single_and_double_layout() {
    let (mut app, _) = App::boot(Options::default());
    let doc = Arc::new(engine::DocInfo {
        id: 1,
        path: PathBuf::new(),
        title: String::new(),
        pages: vec![
            engine::PageSize {
                width: 612.0,
                height: 792.0,
            };
            5
        ],
        outline: Vec::new(),
    });
    app.tab.order.reset(5);
    app.tab.viewer_order.reset(5);
    app.tab.viewer.set_viewport(Size::new(1000.0, 800.0));
    app.tab.viewer.set_document(doc);

    let press = |app: &mut App, key: Named| {
        let _ = app.update(Message::Key(keyboard::Event::KeyPressed {
            key: Key::Named(key),
            modified_key: Key::Named(key),
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::default(),
            text: None,
            repeat: false,
        }));
    };

    // Single-page layout steps page by page with smooth scroll animation.
    assert_eq!(app.current_page(), 0);
    press(&mut app, Named::ArrowDown);
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    assert_eq!(app.current_page(), 1);
    assert_eq!(app.tab.page_input, "2");
    // Rapid consecutive ArrowDown presses retarget across multiple pages mid-flight.
    press(&mut app, Named::ArrowDown);
    assert!(app.tab.viewer.scrolling());
    press(&mut app, Named::ArrowDown);
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    assert_eq!(app.current_page(), 3);
    press(&mut app, Named::ArrowUp);
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    assert_eq!(app.current_page(), 2);
    press(&mut app, Named::ArrowUp);
    settle_scroll(&mut app);
    assert_eq!(app.current_page(), 1);
    assert_eq!(app.tab.page_input, "2");

    // Pressing Down on the last page scrolled partway down does not jump backward.
    app.tab.viewer.go_to_page(4);
    app.tab.viewer.scroll_by(0.0, 120.0);
    let bottom_y = app.tab.viewer.page_rect(4).y;
    press(&mut app, Named::ArrowDown);
    assert!(!app.tab.viewer.scrolling());
    assert_eq!(app.current_page(), 4);
    assert_eq!(app.tab.viewer.page_rect(4).y, bottom_y);

    // Double-page layout steps spread by spread with smooth scroll animation: [0,1] -> [2,3] -> [4].
    app.tab.viewer.set_double_page(true);
    app.tab.viewer.go_to_page(1);
    assert_eq!(app.current_page(), 1);
    press(&mut app, Named::ArrowDown);
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    assert_eq!(app.current_page(), 2);
    press(&mut app, Named::ArrowDown);
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    assert_eq!(app.current_page(), 4);
    press(&mut app, Named::ArrowUp);
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    assert_eq!(app.current_page(), 2);
    press(&mut app, Named::ArrowUp);
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    assert_eq!(app.current_page(), 0);

    // Organizer keeps its own grid focus navigation without starting Reader scroll animation.
    app.set_view(ViewMode::Organizer);
    press(&mut app, Named::ArrowDown);
    assert!(!app.tab.viewer.scrolling());

    // Presentation keeps its own immediate page stepping without Reader scroll animation.
    app.set_view(ViewMode::Reader);
    let _ = app.start_presentation(false);
    assert!(!app.tab.viewer.scrolling());
    press(&mut app, Named::ArrowDown);
    assert!(!app.tab.viewer.scrolling());
    assert_eq!(app.current_page(), 1);
    let _ = app.stop_presentation();
}

#[test]
fn language_switch_updates_toasts_and_views() {
    use iced::theme::Base as _;

    let (mut app, _) = App::boot(Options::default());
    assert_eq!(app.language, Language::Zh);

    let _ = app.update(Message::SetLanguage(Language::En));
    assert_eq!(app.language, Language::En);
    assert_eq!(app.theme().name(), "FFPDF Dark");

    let _ = app.update(Message::ToggleImmersive);
    assert!(
        app.toast
            .as_ref()
            .unwrap()
            .text
            .contains("Immersive mode on")
    );
    let _ = app.update(Message::ToggleImmersive);
    assert!(
        app.toast
            .as_ref()
            .unwrap()
            .text
            .contains("Immersive mode off")
    );

    app.more_open = true;
    let size = Size::new(1600.0, 900.0);
    let mut ui = iced_test::Simulator::with_size(
        iced::Settings {
            default_font: ui::font(),
            ..iced::Settings::default()
        },
        size,
        app.view(),
    );
    assert!(ui.find("No document open").is_ok());
    assert!(ui.find("Pages").is_ok());
    assert!(ui.find("Bookmarks").is_ok());
    assert!(ui.find("Settings…").is_ok());
    assert!(ui.find("Close Document").is_ok());
    assert!(ui.find("Export…").is_ok());
}

#[test]
fn close_document_menu_item_closes_active_document_without_exiting() {
    let size = Size::new(1360.0, 870.0);

    // 1. With no document open, Close Document is visible in the menu but disabled.
    let (mut app, _) = App::boot(Options::default());
    app.more_open = true;
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        assert!(ui.find("关闭当前文档").is_ok());
        ui.click("关闭当前文档").unwrap();
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(
            !messages
                .iter()
                .any(|message| matches!(message, Message::CloseDocument)),
            "disabled menu item must not emit CloseDocument"
        );
    }

    // 2. Open a disposable PDF, verify Close Document emits Message::CloseDocument,
    // closes cleanly, releases the file handle, and allows opening another document.
    let path = std::env::temp_dir().join(format!(
        "folio-close-doc-{}-{}.pdf",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::copy(fixture_path(), &path).unwrap();
    let (mut app, _) = App::boot(Options {
        file: Some(path.clone()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    app.more_open = true;
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        ui.click("关闭当前文档").unwrap();
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, Message::CloseDocument))
        );
    }

    let _ = app.update(Message::CloseDocument);
    assert!(app.document().is_none());
    assert_eq!(app.title(), "FFPDF");
    assert!(!app.more_open);
    assert!(app.tab.page_input.is_empty());

    // Worker drops the PDFium session so the file can be removed on Windows.
    let deadline = Instant::now() + Duration::from_secs(5);
    while std::fs::remove_file(&path).is_err() {
        assert!(
            Instant::now() < deadline,
            "closing document should release underlying PDF file handle"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // 3. Can open another document after closing, and unsaved edits prompt before closing.
    let _ = app.update(Message::Open(Some(fixture_path())));
    settle(&mut app, |app| app.document().is_some());
    let _ = app.update(Message::Rotate(1));
    settle(&mut app, |app| {
        !app.document_busy() && app.tab.edits.dirty()
    });

    let _ = app.update(Message::CloseDocument);
    assert!(app.document().is_some());
    assert_eq!(
        app.dialog.as_ref().map(|dialog| dialog.kind),
        Some(dialog::Kind::Leave)
    );
    let _ = app.update(Message::LeaveChoice(LeaveChoice::Discard));
    assert!(app.document().is_none());
    assert!(!app.tab.edits.dirty());
}

#[test]
fn internal_link_jump_supports_back_forward_shortcuts_and_capsule() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());

    assert!(!app.can_navigate_back());
    assert!(!app.can_navigate_forward());

    // Start part-way down page 1, then follow an internal link to page 2.
    app.tab.viewer.go_to(0, Some(90.0));
    let origin = app.tab.viewer.reading_position();
    app.follow(Target::Page {
        page: 1,
        top: Some(52.0),
    });
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    let jumped = app.tab.viewer.reading_position();
    assert_eq!(jumped.page, 1);
    assert!(app.can_navigate_back());
    assert_eq!(app.navigation_back_page(), Some(0));
    assert!(!app.can_navigate_forward());

    // Mouse side buttons map to NavigateBack / NavigateForward.
    let back_mouse = window_event(
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Back)),
        iced::event::Status::Ignored,
        window::Id::unique(),
    );
    assert!(matches!(back_mouse, Some(Message::NavigateBack)));
    let fwd_mouse = window_event(
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
            iced::mouse::Button::Forward,
        )),
        iced::event::Status::Ignored,
        window::Id::unique(),
    );
    assert!(matches!(fwd_mouse, Some(Message::NavigateForward)));

    // Bottom-right capsule: clicking enabled Back button emits NavigateBack,
    // and clicking disabled Forward button does not leak to Viewer.
    {
        let size = Size::new(1360.0, 870.0);
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        // Vertical capsule is right-aligned with the top-right toolbar (`right = edge`,
        // `bottom = edge`, width 40, height 74): Back (up arrow) on top, Forward (down arrow) below.
        let edge = theme::edge_for(app.chrome_style, size.width);
        let capsule_x = size.width - edge - 20.0;
        let back_y = size.height - edge - 74.0 + 6.0 + 15.0;
        let forward_y = back_y + 32.0;
        let press =
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left));
        let release = iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
            iced::mouse::Button::Left,
        ));
        ui.point_at(Point::new(capsule_x, forward_y));
        ui.simulate([press.clone(), release.clone()]);
        ui.point_at(Point::new(capsule_x, back_y));
        ui.simulate([press, release]);
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, Message::NavigateBack)),
            "expected NavigateBack from bottom-right capsule"
        );
        assert!(
            !messages
                .iter()
                .any(|message| matches!(message, Message::Viewer(_))),
            "disabled Forward button click should not leak to Viewer"
        );
    }

    // Alt+Left goes back smoothly to the exact origin page & offset.
    let _ = app.update(Message::Key(keyboard::Event::KeyPressed {
        key: Key::Named(Named::ArrowLeft),
        modified_key: Key::Named(Named::ArrowLeft),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::ArrowLeft),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::ALT,
        text: None,
        repeat: false,
    }));
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    let returned = app.tab.viewer.reading_position();
    assert_eq!(returned.page, origin.page);
    assert!((returned.top - origin.top).abs() < 2.0);
    assert!(!app.can_navigate_back());
    assert!(app.can_navigate_forward());
    assert_eq!(app.navigation_forward_page(), Some(1));

    // Ignored in Organizer mode.
    app.set_view(ViewMode::Organizer);
    let _ = app.update(Message::NavigateForward);
    assert!(app.can_navigate_forward());

    // Works again in Reader mode (and in immersive mode) with smooth scroll animation.
    app.set_view(ViewMode::Reader);
    app.immersive = true;
    let _ = app.update(Message::Key(keyboard::Event::KeyPressed {
        key: Key::Named(Named::ArrowRight),
        modified_key: Key::Named(Named::ArrowRight),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::ArrowRight),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::ALT,
        text: None,
        repeat: false,
    }));
    assert!(app.tab.viewer.scrolling());
    settle_scroll(&mut app);
    let forward = app.tab.viewer.reading_position();
    assert_eq!(forward.page, jumped.page);
    assert!((forward.top - jumped.top).abs() < 2.0);
    assert!(app.can_navigate_back());
    assert!(!app.can_navigate_forward());

    // Closing the document clears navigation history.
    let _ = app.update(Message::CloseDocument);
    assert!(!app.can_navigate_back());
    assert!(!app.can_navigate_forward());
}

#[test]
fn system_theme_option_follows_os_changes_only_when_selected() {
    let (mut app, _) = App::boot(Options::default());
    assert_eq!(app.theme_mode, ThemeMode::Dark);
    assert!(app.palette.is_dark);

    // Open Settings and verify "系统" button emits SetTheme(ThemeMode::System).
    let _ = app.update(Message::ShowSettings);
    app.dialog_motion = Tween::new(1.0);
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            Size::new(1000.0, 760.0),
            app.view(),
        );
        assert!(ui.find("浅色").is_ok());
        assert!(ui.find("深色").is_ok());
        ui.click("系统").unwrap();
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, Message::SetTheme(ThemeMode::System)))
        );
    }

    // Switching to System tracks OS theme changes in both directions.
    let _ = app.update(Message::SetTheme(ThemeMode::System));
    assert_eq!(app.theme_mode, ThemeMode::System);
    let _ = app.update(Message::SystemThemeChanged(iced::theme::Mode::Light));
    assert!(!app.palette.is_dark);
    let _ = app.update(Message::SystemThemeChanged(iced::theme::Mode::Dark));
    assert!(app.palette.is_dark);

    // Pinning to Light ignores subsequent OS Dark events, then re-selecting System picks up Dark.
    let _ = app.update(Message::SetTheme(ThemeMode::Light));
    assert!(!app.palette.is_dark);
    let _ = app.update(Message::SystemThemeChanged(iced::theme::Mode::Dark));
    assert!(!app.palette.is_dark);
    let _ = app.update(Message::SetTheme(ThemeMode::System));
    assert!(app.palette.is_dark);

    // English settings also render the System option.
    let _ = app.update(Message::SetLanguage(Language::En));
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            Size::new(1000.0, 760.0),
            app.view(),
        );
        assert!(ui.find("Light").is_ok());
        assert!(ui.find("Dark").is_ok());
        assert!(ui.find("System").is_ok());
    }
}

#[test]
fn opened_primes_tile_budget_before_batched_prefetch_tiles() {
    let doc = Arc::new(DocInfo {
        id: 1,
        path: PathBuf::from("startup-plan.pdf"),
        title: String::new(),
        pages: vec![
            engine::PageSize {
                width: 1191.0,
                height: 670.0,
            };
            10
        ],
        outline: Vec::new(),
    });

    // Precompute the exact tile set `plan()` renders at 1.75x DPI (> 8 MiB)
    // on a separate app so the app under test receives `Opened` + tiles in
    // one uninterrupted `drain()`-style batch without calling `wanted()`.
    let tiles = {
        let (mut probe, _) = App::boot(Options {
            scale_factor: Some(1.75),
            ..Options::default()
        });
        probe.tab.opening = Some(Opening {
            request: 1,
            path: doc.path.clone(),
        });
        let _ = probe.engine_event(engine::Event::Opened {
            request: 1,
            info: Arc::clone(&doc),
        });
        probe.tab.viewer.wanted(0..0).tiles
    };
    let tile_bytes = (engine::TILE as usize) * (engine::TILE as usize) * 4;
    assert!(
        tiles.len() * tile_bytes > 8 * 1024 * 1024,
        "expected startup tile batch to exceed the 8 MiB floor, got {} tiles",
        tiles.len()
    );

    let (mut app, _) = App::boot(Options {
        scale_factor: Some(1.75),
        ..Options::default()
    });
    app.tab.opening = Some(Opening {
        request: 1,
        path: doc.path.clone(),
    });
    let _ = app.engine_event(engine::Event::Opened {
        request: 1,
        info: Arc::clone(&doc),
    });
    for key in tiles {
        let _ = app.engine_event(engine::Event::Tile {
            doc: doc.id,
            key,
            bitmap: engine::Bitmap {
                width: engine::TILE,
                height: engine::TILE,
                rgba: vec![0; tile_bytes],
            },
        });
    }
    app.sync();

    assert!(
        app.tab.viewer.is_complete(),
        "prefetch tiles in the initial drain batch must not evict visible page-0 tiles"
    );
    assert!(app.tab.viewer.wanted(0..0).tiles.is_empty());
}

#[test]
fn frame_mark_flushes_ready_opening_document_before_first_draw() {
    let size = Size::new(1360.0, 870.0);
    let redraw = || iced::Event::Window(window::Event::RedrawRequested(Instant::now()));

    // Empty launch (not opening): never flushes engine on redraw.
    let (mut app, _) = App::boot(Options::default());
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, app.view());
        ui.simulate([redraw()]);
        let engine_msgs = ui
            .into_messages()
            .filter(|m| matches!(m, Message::Engine))
            .count();
        assert_eq!(engine_msgs, 0);
    }

    // Opening in progress, but engine has no events queued yet: do not stall.
    app.tab.opening = Some(Opening {
        request: 1,
        path: PathBuf::from("slow.pdf"),
    });
    app.tab.pending.store(false, Ordering::SeqCst);
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, app.view());
        ui.simulate([redraw()]);
        let engine_msgs = ui
            .into_messages()
            .filter(|m| matches!(m, Message::Engine))
            .count();
        assert_eq!(engine_msgs, 0);
    }

    // Opening document already has queued engine events: flush once before Frame 1 draws.
    app.tab.pending.store(true, Ordering::SeqCst);
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, app.view());
        ui.simulate([redraw(), redraw()]);
        let engine_msgs = ui
            .into_messages()
            .filter(|m| matches!(m, Message::Engine))
            .count();
        assert_eq!(engine_msgs, 1);
    }
}

#[test]
fn initial_window_show_runs_once_with_theme_canvas_color() {
    let (mut app, _) = App::boot(Options::default());
    app.window_rt.shown = false;

    assert_ne!(
        native_window::window_canvas_color(Palette::DARK),
        native_window::window_canvas_color(Palette::LIGHT)
    );

    let _ = app.update(Message::WindowSize(Size::new(1360.0, 870.0)));
    assert!(app.window_rt.shown);

    let _ = app.update(Message::ScaleFactor(1.75));
    assert!(app.window_rt.shown);
}

#[test]
fn annotation_dirty_leave_prompt_save_reopen_and_raster_export_respect_eye_toggle() {
    let root = std::env::temp_dir().join(format!("folio-app-ann-stage3-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let pdf_path = root.join("annotated.pdf");
    std::fs::copy(fixture_path(), &pdf_path).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(pdf_path.clone()),
        sidebar: Some("hidden".into()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    assert!(!app.is_dirty());

    // Enter annotation mode, draw a filled red rectangle on page 0.
    let _ = app.update(Message::Annotation(AnnotationMessage::ToggleMode));
    let _ = app.update(Message::Annotation(AnnotationMessage::SelectTool(
        ToolId::Rect,
    )));
    let _ = app.update(Message::Annotation(AnnotationMessage::ToggleFill(true)));
    let _ = app.update(Message::Annotation(AnnotationMessage::SetColorFor {
        target: crate::annotation::color::ColorTarget::Fill,
        rgba: [1.0, 0.0, 0.0, 1.0],
    }));

    let view = PageView::new(
        Rectangle::new(Point::ORIGIN, Size::new(600.0, 800.0)),
        Size::new(612.0, 792.0),
        0,
        crate::engine::NormalizedCrop::FULL,
    );
    let hit0 = make_page_hit(0, view, Point::new(80.0, 80.0));
    let hit1 = make_page_hit(0, view, Point::new(360.0, 320.0));
    assert!(app.tab.annotation.pointer_down(hit0, false).consumed);
    app.tab
        .annotation
        .pointer_drag(hit1.point_vis, hit1.view, PointerMods::default());
    assert!(app.tab.annotation.pointer_up().recorded_edit);
    app.record_annotation_undo();

    // Annotation-only edit marks App dirty even when page edits are clean.
    assert!(!app.tab.edits.dirty());
    assert!(app.is_dirty());
    assert!(app.title().starts_with("● "));

    // Trying to close the dirty annotated document shows the unsaved Leave dialog; choosing Save persists!
    let _ = app.update(Message::CloseDocument);
    assert_eq!(app.dialog.as_ref().unwrap().kind, dialog::Kind::Leave);
    let _ = app.update(Message::LeaveChoice(LeaveChoice::Save));
    settle(&mut app, |a| !a.document_busy() && a.document().is_none());
    assert!(!app.is_dirty());

    // Reopen the saved PDF: lossless annotations load automatically via AnnotationsLoaded!
    app.open(pdf_path.clone());
    settle(&mut app, |a| {
        a.tab.opening.is_none()
            && a.document().is_some_and(|d| d.path == pdf_path)
            && a.tab.annotation.total_count() == 1
    });
    assert_eq!(app.tab.annotation.total_count(), 1);
    assert!(app.tab.annotation.visible);
    assert!(!app.is_dirty());

    // Raster PNG export with Eye ON vs Eye OFF produces different pixels!
    let settings = crate::engine::raster::Settings {
        format: crate::engine::raster::Format::Png,
        dpi: 72.0,
        quality: 90,
    };
    let out_visible = root.join("export_visible");
    let snap_vis = app.annotation_export_snapshot();
    let req_vis = app.tab.engine.export_raster_with_annotations(
        out_visible.clone(),
        settings,
        Some(vec![0]),
        Some(snap_vis),
    );
    app.jobs.pending_job = Some(PendingJob {
        request: req_vis,
        doc: app.document().unwrap().id,
        kind: JobKind::Raster,
        path: out_visible.clone(),
    });
    settle(&mut app, |a| !a.document_busy());

    // Toggle Eye OFF and export again.
    let _ = app.update(Message::Annotation(AnnotationMessage::ToggleVisible));
    assert!(!app.tab.annotation.visible);
    let out_hidden = root.join("export_hidden");
    let snap_hid = app.annotation_export_snapshot();
    let req_hid = app.tab.engine.export_raster_with_annotations(
        out_hidden.clone(),
        settings,
        Some(vec![0]),
        Some(snap_hid),
    );
    app.jobs.pending_job = Some(PendingJob {
        request: req_hid,
        doc: app.document().unwrap().id,
        kind: JobKind::Raster,
        path: out_hidden.clone(),
    });
    settle(&mut app, |a| !a.document_busy());

    let vis_png = std::fs::read_dir(&out_visible)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let hid_png = std::fs::read_dir(&out_hidden)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let vis_bytes = std::fs::read(vis_png).unwrap();
    let hid_bytes = std::fs::read(hid_png).unwrap();
    assert_ne!(
        vis_bytes, hid_bytes,
        "PNG export with Eye ON must burn visible annotations differently from Eye OFF"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn empty_window_opens_document_via_welcome_button_dialog_recent_and_drop() {
    for chrome in [theme::ChromeStyle::Windows, theme::ChromeStyle::MacOs] {
        let (mut app, _) = App::boot(Options {
            chrome: Some(chrome),
            ..Options::default()
        });
        assert!(app.document().is_none());
        assert!(!app.tab.annotation.is_dirty());
        assert!(!app.is_dirty());

        // 1. Welcome screen primary button is reachable and emits `Message::OpenDialog`.
        {
            let mut ui = iced_test::Simulator::with_size(
                iced::Settings {
                    default_font: ui::font(),
                    ..iced::Settings::default()
                },
                WINDOW,
                app.view(),
            );
            ui.click("打开 PDF 或图片").unwrap();
            let msgs: Vec<_> = ui.into_messages().collect();
            assert!(msgs.iter().any(|m| matches!(m, Message::OpenDialog)));
        }

        // 2. Picking a file (`Message::Open(Some(..))`) from an empty window opens cleanly
        //    without being swallowed by `request_leave`.
        let _ = app.update(Message::Open(Some(fixture_path())));
        assert!(app.dialog.is_none());
        assert!(app.tab.opening.is_some());
        settle(&mut app, |a| {
            a.tab.opening.is_none() && a.document().is_some()
        });
        assert_eq!(app.tab.viewer.page_count(), 3);
        assert!(!app.is_dirty());

        // 3. Close document -> return to empty welcome state -> open via File Drop.
        let _ = app.update(Message::CloseDocument);
        assert!(app.document().is_none());
        assert!(!app.is_dirty());

        let _ = app.update(Message::DropAt {
            path: fixture_path(),
            point: Some(Point::new(680.0, 420.0)),
        });
        settle(&mut app, |a| {
            a.tab.opening.is_none() && a.document().is_some()
        });
        assert_eq!(app.tab.viewer.page_count(), 3);

        // 4. Close again -> open via `Message::OpenRecent`.
        let _ = app.update(Message::CloseDocument);
        assert!(app.document().is_none());
        assert!(!app.is_dirty());
        let _ = app.update(Message::OpenRecent(fixture_path()));
        settle(&mut app, |a| {
            a.tab.opening.is_none() && a.document().is_some()
        });
        assert_eq!(app.tab.viewer.page_count(), 3);
    }
}

#[test]
fn unified_undo_timeline_stays_synced_with_coalesced_sliders_nudges_and_page_edits() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        sidebar: Some("hidden".into()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });

    // 1. Draw a rectangle on page 0.
    let _ = app.update(Message::Annotation(AnnotationMessage::ToggleMode));
    let _ = app.update(Message::Annotation(AnnotationMessage::SelectTool(
        ToolId::Rect,
    )));
    let view = PageView::new(
        Rectangle::new(Point::ORIGIN, Size::new(600.0, 800.0)),
        Size::new(612.0, 792.0),
        0,
        crate::engine::NormalizedCrop::FULL,
    );
    let hit0 = make_page_hit(0, view, Point::new(80.0, 80.0));
    let hit1 = make_page_hit(0, view, Point::new(300.0, 260.0));
    assert!(app.tab.annotation.pointer_down(hit0, false).consumed);
    app.tab
        .annotation
        .pointer_drag(hit1.point_vis, hit1.view, PointerMods::default());
    assert!(app.tab.annotation.pointer_up().recorded_edit);
    assert!(app.tab.annotation.selected().is_some());
    app.record_annotation_undo();
    assert_eq!(app.tab.undo_timeline.len(), 1);

    // Newly drawn rectangle stays selected immediately for live slider tweaking.
    assert!(app.tab.annotation.selected().is_some());

    // 2. Drag StrokeWidth slider across 8 ticks -> App::undo_timeline grows by only 1!
    for w in [3.0, 4.0, 5.5, 7.0, 8.5, 9.5, 11.0, 12.0] {
        let _ = app.update(Message::Annotation(AnnotationMessage::SetStrokeWidth(w)));
    }
    assert_eq!(app.tab.undo_timeline.len(), 2);
    assert!(
        (app.tab
            .annotation
            .selected_annotation()
            .unwrap()
            .style
            .stroke_width
            - 12.0)
            .abs()
            < 1e-6
    );

    // 3. Rotate page 0, Undo while busy (guarded without corrupting timeline!), settle,
    //    then Undo that page rotation and drag Opacity: PageEdit redo stack must clear symmetrically.
    let _ = app.update(Message::Rotate(1));
    assert_eq!(app.tab.undo_timeline.len(), 3);
    // Pressing Undo while engine edit is still in-flight preserves the timeline entry cleanly!
    let _ = app.update(Message::Undo);
    assert_eq!(app.tab.undo_timeline.len(), 3);
    assert!(app.tab.redo_timeline.is_empty());

    settle(&mut app, |a| !a.document_busy());
    let _ = app.update(Message::Undo);
    settle(&mut app, |a| !a.document_busy());
    assert!(app.tab.edits.can_redo());
    assert!(app.can_redo());

    for op in [0.85, 0.7, 0.55, 0.4] {
        let _ = app.update(Message::Annotation(AnnotationMessage::SetOpacity(op)));
    }
    assert!(!app.tab.edits.can_redo());
    assert!(!app.can_redo());
    assert_eq!(app.tab.undo_timeline.len(), 3);

    // 4. Three Undos cleanly revert: Opacity drag -> StrokeWidth drag -> Creation!
    let _ = app.update(Message::Undo);
    assert!(
        (app.tab
            .annotation
            .selected_annotation()
            .unwrap()
            .style
            .opacity
            - 1.0)
            .abs()
            < 1e-6
    );
    assert!(
        (app.tab
            .annotation
            .selected_annotation()
            .unwrap()
            .style
            .stroke_width
            - 12.0)
            .abs()
            < 1e-6
    );

    let _ = app.update(Message::Undo);
    assert!(
        (app.tab
            .annotation
            .selected_annotation()
            .unwrap()
            .style
            .stroke_width
            - crate::annotation::model::AnnotationStyle::default_shape().stroke_width)
            .abs()
            < 1e-6
    );

    let _ = app.update(Message::Undo);
    assert!(!app.tab.annotation.has_any_annotations());
    assert!(!app.is_dirty());
}

#[test]
fn multi_tab_open_dedup_switch_preserve_state_and_dirty_close_protection() {
    let root = std::env::temp_dir().join(format!("folio-multitab-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let doc_a = root.join("doc-a.pdf");
    let doc_b = root.join("doc-b.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        chrome: Some(theme::ChromeStyle::MacOs),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });

    // Single document: 1 tab slot, tab bar hidden (`secondary_toolbar_height == 0.0`).
    assert_eq!(app.tab_entries().len(), 1);
    assert_eq!(app.secondary_toolbar_height(), 0.0);

    // Navigate to page 2 and make an edit on doc A.
    app.tab.viewer.go_to_page(2);
    let _ = app.update(Message::Rotate(1));
    settle(&mut app, |a| !a.document_busy());
    assert!(app.is_dirty());

    // Open doc B -> opens in a 2nd tab without losing doc A's unsaved edit!
    let _ = app.update(Message::Open(Some(doc_b.clone())));
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some_and(|d| d.path == doc_b)
    });
    assert_eq!(app.tab_entries().len(), 2);
    assert_eq!(app.active_tab, 1);
    assert_eq!(app.secondary_toolbar_height(), theme::TAB_BAR_HEIGHT);
    assert!(!app.is_dirty());
    assert!(app.tab_entries()[0].dirty);
    assert!(!app.tab_entries()[1].dirty);

    // Opening doc A again deduplicates and switches straight back to tab 0,
    // preserving page 2 and unsaved edit without reloading!
    let _ = app.update(Message::Open(Some(doc_a.clone())));
    assert_eq!(app.tab_entries().len(), 2);
    assert_eq!(app.active_tab, 0);
    assert_eq!(app.document().unwrap().path, doc_a);
    assert_eq!(app.tab.viewer.current_page(), 2);
    assert!(app.is_dirty());

    // StepTab cycles cleanly to tab 1.
    let _ = app.update(Message::StepTab(1));
    assert_eq!(app.active_tab, 1);
    assert_eq!(app.document().unwrap().path, doc_b);

    // Closing dormant dirty tab 0 switches to tab 0 and prompts Kind::Leave!
    let _ = app.update(Message::CloseTab(0));
    assert_eq!(app.active_tab, 0);
    assert_eq!(app.dialog.as_ref().unwrap().kind, dialog::Kind::Leave);

    // Choosing Discard closes tab 0 and activates tab 1 (single tab -> bar hides!).
    let _ = app.update(Message::LeaveChoice(LeaveChoice::Discard));
    assert_eq!(app.tab_entries().len(), 1);
    assert_eq!(app.active_tab, 0);
    assert_eq!(app.document().unwrap().path, doc_b);
    assert_eq!(app.secondary_toolbar_height(), 0.0);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn tab_drag_tear_off_and_drag_back_cancel_animate_remaining_tab_width() {
    let root = std::env::temp_dir().join(format!("folio-tab-drag-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let doc_a = root.join("alpha.pdf");
    let doc_b = root.join("beta.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        extra_files: vec![doc_b.clone()],
        chrome: Some(theme::ChromeStyle::MacOs),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    assert_eq!(app.tab_entries().len(), 2);
    assert_eq!(app.secondary_toolbar_height(), theme::TAB_BAR_HEIGHT);

    let rect = ui::tabs::bar_rect(&app, app.window_size.width);
    let inside = Point::new(rect.x + rect.width * 0.75, rect.y + rect.height * 0.5);
    let outside = Point::new(
        inside.x,
        rect.y + rect.height + tabs::TAB_DETACH_DISTANCE + 24.0,
    );

    // 1. Press tab 1 and drag outside the tab bar -> enters detached preview and
    //    shrinks tab 1's width weight toward 0.0 so tab 0 expands to full width.
    let _ = app.update(Message::TabPress(1));
    let _ = app.update(Message::TabDragMove(inside));
    let _ = app.update(Message::TabDragMove(outside));
    assert!(app.tab_drag.is_some_and(|d| d.detached));
    assert_eq!(app.tab_slots[1].width.to, 0.0);

    let after_detach =
        Instant::now() + crate::motion::duration::TAB_DETACH + Duration::from_millis(20);
    let _ = app.update(Message::Animate(after_detach));
    assert!(app.tab_slots[1].width.value <= 0.01);
    assert_eq!(app.tab_slots[0].width.value, 1.0);
    assert!((app.tab_drag.unwrap().detach_morph.value - 1.0).abs() < 0.01);
    // Before release, the 2-tab bar is still present with tab 0 expanded.
    assert_eq!(app.tab_slots.len(), 2);

    // 2. Drag back into the tab bar without releasing -> cancels tear-off and
    //    restores tab 1's width weight toward 1.0 so tab 0 shrinks back to make room.
    let _ = app.update(Message::TabDragMove(inside));
    assert!(app.tab_drag.is_some_and(|d| !d.detached));
    assert_eq!(app.tab_slots[1].width.to, 1.0);

    let after_reattach =
        Instant::now() + crate::motion::duration::TAB_DETACH + Duration::from_millis(20);
    let _ = app.update(Message::Animate(after_reattach));
    assert!((app.tab_slots[1].width.value - 1.0).abs() < 0.01);
    assert!(app.tab_drag.unwrap().detach_morph.value <= 0.01);

    // Release inside -> stays 2 tabs.
    let _ = app.update(Message::TabDragRelease);
    assert!(app.tab_drag.is_none());
    assert_eq!(app.tab_slots.len(), 2);

    // 3. Drag outside again and release -> detaches tab 1 into a new window and
    //    collapses the original window back to a single tab (hiding the tab bar).
    let _ = app.update(Message::TabPress(1));
    let _ = app.update(Message::TabDragMove(inside));
    let _ = app.update(Message::TabDragMove(outside));
    let _ = app.update(Message::TabDragRelease);
    assert!(app.tab_drag.is_none());
    assert_eq!(app.tab_slots.len(), 1);
    assert_eq!(app.active_tab, 0);
    assert_eq!(app.document().unwrap().path, doc_a);
    assert_eq!(app.secondary_toolbar_height(), 0.0);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn multi_file_drop_opens_first_active_and_rest_in_background_without_flicker() {
    let root = std::env::temp_dir().join(format!("folio-multidrop-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let doc_a = root.join("one.pdf");
    let doc_b = root.join("two.pdf");
    let doc_c = root.join("three.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();
    std::fs::copy(fixture_path(), &doc_c).unwrap();

    let (mut app, _) = App::boot(Options {
        chrome: Some(theme::ChromeStyle::MacOs),
        ..Options::default()
    });
    let canvas = Point::new(800.0, 420.0);

    // Drop three files simultaneously onto the canvas.
    let _ = app.update(Message::DropAt {
        path: doc_a.clone(),
        point: Some(canvas),
    });
    let _ = app.update(Message::DropAt {
        path: doc_b.clone(),
        point: Some(canvas),
    });
    let _ = app.update(Message::DropAt {
        path: doc_c.clone(),
        point: Some(canvas),
    });

    // All three tabs are registered immediately; only the first is active (no rapid flicker).
    assert_eq!(app.tab_entries().len(), 3);
    assert_eq!(app.active_tab, 0);
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    assert_eq!(app.document().unwrap().path, doc_a);

    // Switching to background tab 2 immediately displays doc_c once settled.
    let _ = app.update(Message::TabPress(2));
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    assert_eq!(app.active_tab, 2);
    assert_eq!(app.document().unwrap().path, doc_c);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn open_in_tabs_toggle_controls_external_open_tab_vs_separate_window() {
    let root = std::env::temp_dir().join(format!("folio-open-tabs-pref-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let doc_a = root.join("a.pdf");
    let doc_b = root.join("b.pdf");
    let doc_c = root.join("c.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();
    std::fs::copy(fixture_path(), &doc_c).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        chrome: Some(theme::ChromeStyle::MacOs),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    assert!(app.open_in_tabs);

    // With open_in_tabs = true: external open adds a tab in the current window.
    let _ = app.update(Message::OpenExternal(doc_b.clone()));
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some_and(|d| d.path == doc_b)
    });
    assert_eq!(app.tab_entries().len(), 2);

    // Toggle open_in_tabs -> false: external open does NOT add a 3rd tab to this window.
    let _ = app.update(Message::ToggleOpenInTabs);
    assert!(!app.open_in_tabs);
    let _ = app.update(Message::OpenExternal(doc_c.clone()));
    assert_eq!(app.tab_entries().len(), 2);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn tab_drag_reorders_tabs_inside_bar_and_preserves_active_tab() {
    let root = std::env::temp_dir().join(format!("folio-tab-reorder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let doc_a = root.join("one.pdf");
    let doc_b = root.join("two.pdf");
    let doc_c = root.join("three.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();
    std::fs::copy(fixture_path(), &doc_c).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        extra_files: vec![doc_b.clone(), doc_c.clone()],
        chrome: Some(theme::ChromeStyle::MacOs),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    assert_eq!(app.tab_entries().len(), 3);
    assert_eq!(app.tab_entries()[0].title, "one.pdf");
    assert_eq!(app.tab_entries()[1].title, "two.pdf");
    assert_eq!(app.tab_entries()[2].title, "three.pdf");

    let rect = ui::tabs::bar_rect(&app, app.window_size.width);
    let slot0 = Point::new(rect.x + rect.width * 0.16, rect.y + rect.height * 0.5);
    let slot2 = Point::new(rect.x + rect.width * 0.84, rect.y + rect.height * 0.5);

    // Drag tab 0 ("one.pdf") horizontally inside the bar to slot 2.
    let _ = app.update(Message::TabPress(0));
    let _ = app.update(Message::TabDragMove(slot0));
    let _ = app.update(Message::TabDragMove(slot2));
    // Displaced tabs get a positive FLIP slide_x offset that animates smoothly to 0.
    assert!(app.tab_entries()[0].slide_x > 1.0);
    assert!(app.tab_entries()[1].slide_x > 1.0);
    let _ = app.update(Message::TabDragRelease);

    let settled = Instant::now() + crate::motion::duration::TAB_REORDER + Duration::from_millis(20);
    let _ = app.update(Message::Animate(settled));
    assert!(app.tab_entries().iter().all(|e| e.slide_x.abs() < 0.01));

    assert_eq!(app.tab_entries()[0].title, "two.pdf");
    assert_eq!(app.tab_entries()[1].title, "three.pdf");
    assert_eq!(app.tab_entries()[2].title, "one.pdf");
    assert_eq!(app.active_tab, 2);
    assert_eq!(app.document().unwrap().path, doc_a);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn insert_blank_page_adds_page_after_active_and_undoes_cleanly() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        chrome: Some(theme::ChromeStyle::MacOs),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    let initial_pages = app.tab.viewer.page_count();
    assert!(initial_pages >= 2);

    // Move to page 1 (0-based index 0) and insert a blank page right after it.
    app.tab.viewer.go_to_page(0);
    let _ = app.update(Message::InsertBlankPage);
    settle(&mut app, |a| !a.document_busy());
    assert_eq!(app.tab.viewer.page_count(), initial_pages + 1);
    assert!(app.is_dirty());
    // Focus moves to the newly inserted blank page (index 1, 1-based page 2).
    assert_eq!(app.current_page(), 1);
    assert_eq!(app.tab.page_input, "2");

    // Undo removes the inserted blank page cleanly.
    let _ = app.update(Message::Undo);
    settle(&mut app, |a| !a.document_busy());
    assert_eq!(app.tab.viewer.page_count(), initial_pages);
    assert!(!app.is_dirty());
}

#[test]
fn alt_drag_clones_page_with_mid_drag_flyback_and_undo() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    let initial_pages = app.tab.viewer.page_count();
    assert_eq!(initial_pages, 3);
    assert_eq!(app.tab.order.as_sources(), &[0, 1, 2]);

    // Normal move-drag previews reordering source 0 to slot 2.
    let _ = app.update(Message::SidebarPageDrag {
        source: 0,
        slot: 2,
        scroll: 0.0,
        clone: false,
        commit: false,
    });
    assert_eq!(app.tab.order.as_sources(), &[1, 2, 0]);
    assert_eq!(app.clone_drag_slot_for(file_drop::Zone::Sidebar), None);

    // Pressing Alt mid-drag restores original order (triggering FLIP fly-back)
    // and opens a clone insertion gap at slot 2.
    let _ = app.update(Message::SidebarPageDrag {
        source: 0,
        slot: 2,
        scroll: 0.0,
        clone: true,
        commit: false,
    });
    assert_eq!(app.tab.order.as_sources(), &[0, 1, 2]);
    assert_eq!(app.clone_drag_slot_for(file_drop::Zone::Sidebar), Some(2));

    // Releasing with Alt held clones source 0 at slot 2.
    let _ = app.update(Message::SidebarPageDrag {
        source: 0,
        slot: 2,
        scroll: 0.0,
        clone: true,
        commit: true,
    });
    assert!(app.document_busy());
    settle(&mut app, |a| !a.document_busy());
    assert_eq!(app.tab.viewer.page_count(), 4);
    assert_eq!(app.tab.order.as_sources(), &[0, 1, 3, 2]);
    assert_eq!(app.clone_drag_slot_for(file_drop::Zone::Sidebar), None);
    assert!(app.is_dirty());

    // Undo removes only the cloned page and restores the original 3 pages.
    let _ = app.update(Message::Undo);
    settle(&mut app, |a| !a.document_busy());
    assert_eq!(app.tab.viewer.page_count(), 3);
    assert_eq!(app.tab.order.as_sources(), &[0, 1, 2]);
    assert!(!app.is_dirty());
}

#[test]
fn viewer_wheel_scroll_reveals_active_page_in_sidebar_consistently() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    // Use a short sidebar height so page 3 is initially below the sidebar viewport.
    app.sidebar.open = true;
    app.sidebar.show(sidebar::Tab::Pages);
    app.sidebar.set_pages_size(
        Size::new(220.0, 160.0),
        app.tab.viewer.page_count(),
        &app.tab.order,
        &app.tab.viewer_order,
    );
    assert_eq!(app.current_page(), 0);
    assert_eq!(app.sidebar.offset, 0.0);

    // Smooth wheel-scroll the viewer down to the last page via Message::Animate.
    app.tab.viewer.wheel_by(0.0, 10_000.0);
    let start = Instant::now();
    for step in 1..=40 {
        let _ = app.update(Message::Animate(start + Duration::from_millis(step * 16)));
    }
    assert_eq!(app.current_page(), 2);
    assert!(
        app.sidebar.offset > 0.0,
        "sidebar should scroll to reveal the active page after viewer wheel scroll"
    );
}

#[test]
fn organizer_selection_syncs_and_animates_sidebar_when_manually_opened() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    let _ = app.update(Message::SetView(ViewMode::Organizer));
    // Manually open the sidebar in Organizer with a short height so page 3 is offscreen.
    let _ = app.update(Message::ToggleSidebar);
    app.sidebar.show(sidebar::Tab::Pages);
    app.sidebar.set_pages_size(
        Size::new(220.0, 160.0),
        app.tab.viewer.page_count(),
        &app.tab.order,
        &app.tab.viewer_order,
    );
    assert!(app.sidebar.open);
    assert_eq!(app.sidebar.offset, 0.0);

    // Click page 3 in Organizer: sidebar smoothly animates to reveal it.
    let _ = app.update(Message::OrganizerClicked {
        slot: 2,
        modifiers: keyboard::Modifiers::default(),
        double_click: false,
    });
    assert!(app.sidebar.scrolling());
    let start = Instant::now();
    for step in 1..=40 {
        let _ = app.update(Message::Animate(start + Duration::from_millis(step * 16)));
    }
    assert!(
        app.sidebar.offset > 0.0,
        "manually opened sidebar in Organizer should smoothly reveal clicked page"
    );
}

#[test]
fn annotation_mode_image_drop_inserts_on_canvas_and_opens_outside_canvas() {
    let dir = std::env::temp_dir().join(format!(
        "folio-ann-drop-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let img_path = dir.join("sticker.png");
    let rgba = image::RgbaImage::from_pixel(64, 48, image::Rgba([220, 60, 80, 255]));
    rgba.save(&img_path).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    let pdf_doc_id = app.document().unwrap().id;
    let _ = app.update(Message::Annotation(AnnotationMessage::ToggleMode));
    assert!(app.tab.annotation.mode_open);

    // 1. Dropping image onto the viewer canvas in Annotation Mode inserts an image annotation.
    let canvas = app.viewer_canvas_bounds();
    let canvas_center = Point::new(canvas.center_x(), canvas.center_y());
    let _ = app.update(Message::DropAt {
        path: img_path.clone(),
        point: Some(canvas_center),
    });
    assert_eq!(app.document().unwrap().id, pdf_doc_id);
    assert_eq!(app.tab.annotation.total_count(), 1);
    assert!(app.tab.annotation.selected().is_some());

    // 2. Clipboard paste in Annotation Mode inserts image and text annotations with Undo.
    let (_, _, png) = crate::annotation::image_store::encode_rgba_image(&rgba).unwrap();
    app.insert_clipboard_annotation(crate::annotation::clipboard::ClipboardContent::Image {
        width: 64,
        height: 48,
        png,
    });
    app.insert_clipboard_annotation(crate::annotation::clipboard::ClipboardContent::Text(
        "粘贴文本批注".to_string(),
    ));
    assert_eq!(app.tab.annotation.total_count(), 3);
    assert!(app.tab.annotation.selected().is_some());
    let _ = app.update(Message::Undo);
    assert_eq!(app.tab.annotation.total_count(), 2);

    // 3. Dropping image OUTSIDE the canvas (top draggable chrome bar) opens the image file normally.
    let top_chrome = Point::new(canvas.center_x(), 10.0);
    let _ = app.update(Message::DropAt {
        path: img_path.clone(),
        point: Some(top_chrome),
    });
    assert!(app.tab.opening.is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_updates_keeps_about_dialog_open_and_shows_toast() {
    let (mut app, _) = App::boot(Options::default());
    let _ = app.update(Message::ShowAbout);
    assert_eq!(
        app.dialog.as_ref().map(|dialog| dialog.kind),
        Some(dialog::Kind::About)
    );

    let _ = app.update(Message::CheckUpdates);
    assert_eq!(
        app.dialog.as_ref().map(|dialog| dialog.kind),
        Some(dialog::Kind::About),
        "CheckUpdates should keep the About dialog open"
    );
    assert!(
        app.toast.is_some(),
        "CheckUpdates should surface a toast confirming the copied update command"
    );
}

#[test]
fn trackpad_magnify_and_smart_magnify_handle_reader_organizer_and_guards() {
    let (mut app, _) = App::boot(Options::default());
    app.open(fixture_path());
    settle(&mut app, |app| app.tab.viewer.document().is_some());
    let insets = app.reader_insets_at(app.window_size.width);
    let inside_reader = Point::new(insets.left + 200.0, insets.top + 200.0);
    let outside_reader = Point::new(4.0, 4.0);

    // 1. Pinch inside reader zooms in; pinch outside reader (toolbar/chrome) is ignored.
    let initial_zoom = app.tab.viewer.zoom();
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Magnify {
            magnification: 0.2,
            position: outside_reader,
        },
    ));
    assert!((app.tab.viewer.zoom() - initial_zoom).abs() < 1e-4);

    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Magnify {
            magnification: 0.2,
            position: inside_reader,
        },
    ));
    assert!(app.tab.viewer.zoom() > initial_zoom);
    assert_eq!(app.tab.viewer.fit(), Fit::Manual);

    // 2. Two-finger smart zoom restores Fit::Width from manual zoom with a smooth transition,
    //    and tiny trackpad tap-release scroll jitter does not kill the transition.
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::SmartMagnify {
            position: inside_reader,
        },
    ));
    assert_eq!(app.tab.viewer.fit(), Fit::Width);
    assert!(app.view_transition.is_some());
    let _ = app.update(Message::Viewer(Interaction::Scrolled { dx: 0.5, dy: 1.0 }));
    assert!(
        app.view_transition.is_some(),
        "tiny trackpad tap jitter must not cancel smart-zoom transition"
    );

    // 3. Dialogs block trackpad zoom gestures.
    let zoom_before_dialog = app.tab.viewer.zoom();
    let _ = app.update(Message::ShowAbout);
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Magnify {
            magnification: 0.25,
            position: inside_reader,
        },
    ));
    assert!((app.tab.viewer.zoom() - zoom_before_dialog).abs() < 1e-4);
    app.dialog = None;

    // 4. Two-finger rotate tracks finger angle 1:1 live, snaps back to 0° if released early,
    //    and commits a 90° rotation seamlessly from the released angle past 30°.
    let source0 = app.tab.viewer_order.source_at(0);
    assert_eq!(app.tab.edits.current().rotation_of(source0), 0);

    // Tiny twist within deadzone (< 4°) does not enter live rotation.
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Rotate {
            degrees: -2.0,
            position: inside_reader,
            ended: false,
        },
    ));
    assert!(app.edit_animation.is_none());

    // Twisting to 20° clockwise updates live preview angle without committing yet.
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Rotate {
            degrees: -20.0,
            position: inside_reader,
            ended: false,
        },
    ));
    assert!(
        app.edit_animation
            .as_ref()
            .and_then(EditAnimation::live_angle)
            .is_some_and(|a| a > 0.25 && a < 0.4),
        "expected live clockwise preview angle"
    );
    assert_eq!(app.tab.edits.current().rotation_of(source0), 0);

    // Releasing below 30° snaps back to 0° without modifying the document.
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Rotate {
            degrees: 0.0,
            position: inside_reader,
            ended: true,
        },
    ));
    assert_eq!(app.tab.edits.current().rotation_of(source0), 0);
    assert!(
        app.edit_animation
            .as_ref()
            .is_some_and(|anim| !anim.is_live() && anim.is_active(Instant::now())),
        "expected smooth snap-back animation to 0°"
    );
    app.edit_animation = None;

    // Twisting past 30° clockwise (-44° AppKit -> +40° live) and releasing commits 90° CW,
    // even if incidental pinch jitter arrives mid-twist.
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Rotate {
            degrees: -24.0,
            position: inside_reader,
            ended: false,
        },
    ));
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Magnify {
            magnification: 0.02,
            position: inside_reader,
        },
    ));
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Rotate {
            degrees: -20.0,
            position: inside_reader,
            ended: false,
        },
    ));
    assert!(
        app.edit_animation
            .as_ref()
            .and_then(EditAnimation::live_angle)
            .is_some_and(|a| a > 0.6),
    );
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Rotate {
            degrees: 0.0,
            position: inside_reader,
            ended: true,
        },
    ));
    assert_eq!(app.tab.edits.current().rotation_of(source0), 1);
    settle(&mut app, |app| !app.document_busy());

    // 4b. In double-page layout, rotating with the pointer over page 1 rotates page 1
    //     without changing the active page (page 0).
    let _ = app.update(Message::SetReadingLayout(true));
    app.tab.viewer.focus_page(0);
    let page1_rect = app.tab.viewer.page_rect(1);
    let page1_window_pt = Point::new(
        insets.left + page1_rect.center_x(),
        insets.top + page1_rect.center_y(),
    );
    let source1 = app.tab.viewer_order.source_at(1);
    assert_eq!(app.tab.edits.current().rotation_of(source1), 0);
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Rotate {
            degrees: -44.0,
            position: page1_window_pt,
            ended: false,
        },
    ));
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Rotate {
            degrees: 0.0,
            position: page1_window_pt,
            ended: true,
        },
    ));
    assert_eq!(app.tab.edits.current().rotation_of(source1), 1);
    assert_eq!(app.tab.edits.current().rotation_of(source0), 1);
    assert_eq!(app.current_page(), 0);
    settle(&mut app, |app| !app.document_busy());

    // 5. In Organizer view, pinch adjusts the thumbnail grid track size.
    let _ = app.update(Message::SetView(ViewMode::Organizer));
    let track_before = app.tab.organizer.track;
    let _ = app.update(Message::TrackpadGesture(
        native_window::TrackpadGesture::Magnify {
            magnification: 0.15,
            position: inside_reader,
        },
    ));
    assert!(app.tab.organizer.track > track_before);
}

#[test]
fn switching_tabs_preserves_crop_session_per_tab() {
    let dir = std::env::temp_dir().join(format!(
        "folio-crop-tab-preserve-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let doc_a = dir.join("doc-a.pdf");
    let doc_b = dir.join("doc-b.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });

    // Open a second tab and wait for it to load, then switch back to Tab 0.
    let _ = app.update(Message::OpenExternal(doc_b.clone()));
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some_and(|d| d.path == doc_b)
    });
    assert_eq!(app.tab_slots.len(), 2);
    assert_eq!(app.active_tab, 1);

    let _ = app.update(Message::SelectTab(0));
    assert_eq!(app.active_tab, 0);

    // Enable crop mode on Tab 0.
    let _ = app.update(Message::CropToggle);
    assert!(app.tab.crop.is_some());

    // Switch to Tab 1: crop must be None.
    let _ = app.update(Message::SelectTab(1));
    assert_eq!(app.active_tab, 1);
    assert!(app.tab.crop.is_none());

    // Switch back to Tab 0: crop must be preserved.
    let _ = app.update(Message::SelectTab(0));
    assert_eq!(app.active_tab, 0);
    assert!(app.tab.crop.is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_tab_with_active_crop_does_not_leak_crop_to_next_tab() {
    let dir = std::env::temp_dir().join(format!(
        "folio-crop-tab-close-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let doc_a = dir.join("doc-a.pdf");
    let doc_b = dir.join("doc-b.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });

    let _ = app.update(Message::OpenExternal(doc_b.clone()));
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some_and(|d| d.path == doc_b)
    });
    let _ = app.update(Message::SelectTab(0));
    assert_eq!(app.active_tab, 0);

    // Enable crop mode on Tab 0, then close Tab 0.
    let _ = app.update(Message::CropToggle);
    assert!(app.tab.crop.is_some());

    let _ = app.update(Message::CloseTab(0));
    assert!(
        app.tab.crop.is_none(),
        "Closing a tab with active crop must not leak the crop session to the newly activated tab"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dormant_tab_events_do_not_wake_active_tab_and_drain_on_return() {
    let dir = std::env::temp_dir().join(format!(
        "folio-dormant-wake-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let doc_a = dir.join("doc-a.pdf");
    let doc_b = dir.join("doc-b.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    let _ = app.update(Message::OpenExternal(doc_b.clone()));
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some_and(|d| d.path == doc_b)
    });
    assert_eq!(app.active_tab, 1);

    // Tab 0 is dormant: its active_flag must be false, while active Tab 1 is true.
    let dormant = app.tab_slots[0]
        .session
        .as_ref()
        .expect("tab 0 should hold a dormant session");
    assert!(!dormant.active_flag.load(Ordering::Acquire));
    assert!(app.tab.active_flag.load(Ordering::Acquire));

    // Drain any settled events and verify active tab's pending stays false.
    let _ = app.drain();
    assert!(!app.tab.pending.load(Ordering::Acquire));

    // Switch back to Tab 0: active_flag must be restored to true.
    let _ = app.update(Message::SelectTab(0));
    assert_eq!(app.active_tab, 0);
    assert!(app.tab.active_flag.load(Ordering::Acquire));
    let dormant_b = app.tab_slots[1]
        .session
        .as_ref()
        .expect("tab 1 should hold a dormant session");
    assert!(!dormant_b.active_flag.load(Ordering::Acquire));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn select_tab_and_tab_press_blocked_while_opening() {
    let dir = std::env::temp_dir().join(format!(
        "folio-opening-guard-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let doc_a = dir.join("doc-a.pdf");
    let doc_b = dir.join("doc-b.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    let _ = app.update(Message::OpenExternal(doc_b.clone()));
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some_and(|d| d.path == doc_b)
    });
    let _ = app.update(Message::SelectTab(0));
    assert_eq!(app.active_tab, 0);

    // Simulate an in-flight document open on Tab 0.
    app.tab.opening = Some(Opening {
        request: 999,
        path: doc_a.clone(),
    });
    app.toast = None;

    let _ = app.update(Message::SelectTab(1));
    assert_eq!(app.active_tab, 0);
    assert!(app.toast.is_some());

    app.toast = None;
    let _ = app.update(Message::TabPress(1));
    assert_eq!(app.active_tab, 0);
    assert!(app.tab_drag.is_none());
    assert!(app.toast.is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn switching_tabs_invalidates_inflight_dialog_serial() {
    let dir = std::env::temp_dir().join(format!(
        "folio-dialog-serial-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let doc_a = dir.join("doc-a.pdf");
    let doc_b = dir.join("doc-b.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    let _ = app.update(Message::OpenExternal(doc_b.clone()));
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some_and(|d| d.path == doc_b)
    });
    let _ = app.update(Message::SelectTab(0));
    assert_eq!(app.active_tab, 0);

    let serial_before = app.jobs.dialog_serial;
    let _ = app.update(Message::SelectTab(1));
    assert_eq!(app.active_tab, 1);
    assert!(app.jobs.dialog_serial > serial_before);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn external_open_while_document_busy_queues_background_tab() {
    let dir = std::env::temp_dir().join(format!(
        "folio-busy-external-open-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let doc_a = dir.join("doc-a.pdf");
    let doc_b = dir.join("doc-b.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    let doc_id = app.document().unwrap().id;
    app.jobs.pending_job = Some(PendingJob {
        request: 42,
        doc: doc_id,
        kind: engine::JobKind::Save,
        path: doc_a.clone(),
    });
    assert!(app.document_busy());

    let _ = app.update(Message::OpenExternal(doc_b.clone()));
    assert_eq!(app.active_tab, 0);
    assert_eq!(app.tab_slots.len(), 2);
    assert_eq!(app.tab_slots[1].path.as_deref(), Some(doc_b.as_path()));
    assert!(app.tab_slots[1].session.is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn print_events_deliver_across_tab_switch_and_tab_close() {
    let dir = std::env::temp_dir().join(format!(
        "folio-print-cross-tab-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let doc_a = dir.join("doc-a.pdf");
    let doc_b = dir.join("doc-b.pdf");
    std::fs::copy(fixture_path(), &doc_a).unwrap();
    std::fs::copy(fixture_path(), &doc_b).unwrap();

    let (mut app, _) = App::boot(Options {
        file: Some(doc_a.clone()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    let _ = app.update(Message::OpenExternal(doc_b.clone()));
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some_and(|d| d.path == doc_b)
    });
    let _ = app.update(Message::SelectTab(0));
    assert_eq!(app.active_tab, 0);

    // Start a print job on Tab 0.
    let cancel = Arc::new(AtomicBool::new(false));
    app.jobs.pending_print = Some(PendingPrint {
        request: 77,
        cancel,
        last_progress_at: Instant::now(),
        slow_warned: false,
    });
    app.set_print_toast("正在打印…", 0.0);

    // Switch to Tab 1 and close Tab 0 while print is still in flight.
    let _ = app.update(Message::SelectTab(1));
    assert_eq!(app.active_tab, 1);
    let _ = app.update(Message::CloseTab(0));
    assert_eq!(app.tab_slots.len(), 1);
    assert!(app.jobs.pending_print.is_some());

    // Inject Progress and verify drain updates toast progress.
    app.print_events_tx
        .send(engine::PrintEvent::Progress {
            request: 77,
            done: 1,
            total: 2,
        })
        .unwrap();
    let _ = app.drain();
    assert_eq!(app.toast.as_ref().and_then(|t| t.progress), Some(0.5));

    // Inject Finished and verify pending_print clears and success toast is shown.
    app.print_events_tx
        .send(engine::PrintEvent::Finished {
            request: 77,
            cancelled: false,
        })
        .unwrap();
    let _ = app.drain();
    assert!(app.jobs.pending_print.is_none());
    let toast = app.toast.as_ref().expect("expected completion toast");
    assert!(toast.progress.is_none());
    assert!(toast.action.is_none());
    assert_eq!(toast.tone, Tone::Info);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancel_print_sets_flag_detaches_ui_and_ignores_late_events() {
    let (mut app, _) = App::boot(Options::default());
    let cancel = Arc::new(AtomicBool::new(false));
    app.jobs.pending_print = Some(PendingPrint {
        request: 88,
        cancel: cancel.clone(),
        last_progress_at: Instant::now(),
        slow_warned: false,
    });
    app.set_print_toast("正在打印…", 0.25);

    let _ = app.update(Message::CancelPrint);
    assert!(cancel.load(Ordering::Acquire));
    assert!(app.jobs.pending_print.is_none());
    let cancelled_text = app
        .toast
        .as_ref()
        .expect("expected cancel toast")
        .text
        .clone();
    assert!(app.toast.as_ref().unwrap().action.is_none());

    // Late events for the cancelled request must all be ignored.
    for event in [
        engine::PrintEvent::Progress {
            request: 88,
            done: 2,
            total: 2,
        },
        engine::PrintEvent::Finished {
            request: 88,
            cancelled: false,
        },
        engine::PrintEvent::Failed {
            request: 88,
            error: "driver timeout".into(),
        },
    ] {
        app.print_events_tx.send(event).unwrap();
        let _ = app.drain();
        assert_eq!(app.toast.as_ref().unwrap().text, cancelled_text);
        assert!(app.toast.as_ref().unwrap().action.is_none());
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn slow_print_tick_warns_and_progress_clears_warning() {
    let (mut app, _) = App::boot(Options::default());
    let started = Instant::now();
    app.jobs.pending_print = Some(PendingPrint {
        request: 99,
        cancel: Arc::new(AtomicBool::new(false)),
        last_progress_at: started,
        slow_warned: false,
    });
    app.set_print_toast("正在打印…", 0.25);

    // Tick 11 seconds later -> triggers slow warning while preserving CancelPrint action.
    let _ = app.update(Message::Tick(started + Duration::from_secs(11)));
    assert!(app.jobs.pending_print.as_ref().unwrap().slow_warned);
    let toast = app.toast.as_ref().expect("expected slow-print toast");
    assert!(matches!(
        toast.action.as_ref().map(|a| &a.message),
        Some(Message::CancelPrint)
    ));

    // Progress arrives -> clears slow_warned, restores normal printing text, keeps CancelPrint.
    app.print_events_tx
        .send(engine::PrintEvent::Progress {
            request: 99,
            done: 1,
            total: 2,
        })
        .unwrap();
    let _ = app.drain();
    assert!(!app.jobs.pending_print.as_ref().unwrap().slow_warned);
    let toast = app.toast.as_ref().expect("expected progress toast");
    assert_eq!(toast.progress, Some(0.5));
    assert!(matches!(
        toast.action.as_ref().map(|a| &a.message),
        Some(Message::CancelPrint)
    ));
}

#[test]
fn duplicate_print_while_active_keeps_cancel_print_action() {
    let (mut app, _) = App::boot(Options::default());
    app.jobs.pending_print = Some(PendingPrint {
        request: 101,
        cancel: Arc::new(AtomicBool::new(false)),
        last_progress_at: Instant::now(),
        slow_warned: false,
    });
    app.set_print_toast("正在打印…", 0.4);
    let serial_before = app.jobs.dialog_serial;

    let _ = app.update(Message::Print);
    assert_eq!(app.jobs.dialog_serial, serial_before);
    let toast = app.toast.as_ref().expect("expected active print toast");
    assert_eq!(toast.progress, Some(0.4));
    #[cfg(not(target_os = "macos"))]
    assert!(matches!(
        toast.action.as_ref().map(|a| &a.message),
        Some(Message::CancelPrint)
    ));
}

#[test]
fn rotate_page_animation_captures_annotation_source_and_old_rotation() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    seed_thumbnails(&mut app);

    let source0 = app.tab.viewer_order.source_at(0);
    let sz0 = app.tab.viewer.size(0);
    let _ = app.update(Message::Annotation(AnnotationMessage::ToggleMode));
    let rect0 = app.tab.viewer.page_rect(0);
    let pts0 = Size::new(sz0.width, sz0.height);
    let view0 = PageView::new(rect0, pts0, 0, crate::engine::NormalizedCrop::FULL);
    assert!(app.tab.annotation.insert_pasted_text_annotation(
        source0,
        view0,
        rect0.center(),
        "Rotate sync".into(),
    ));

    let _ = app.update(Message::Rotate(1));
    settle(&mut app, |a| !a.document_busy());
    let anim = app
        .edit_animation
        .as_ref()
        .expect("expected rotate edit animation");
    let page = anim
        .pages
        .iter()
        .find(|p| p.from_slot == 0)
        .expect("expected slot 0 in rotate animation");
    assert_eq!(page.source, source0);
    assert_eq!(page.old_rotation, 0);
    assert!((page.old_page_points.width - sz0.width).abs() < 1e-3);
    assert!((page.old_page_points.height - sz0.height).abs() < 1e-3);
}

#[test]
fn right_click_on_text_selection_opens_menu_and_persists_outline_and_markup() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some() && a.tab.viewer.is_complete()
    });
    // Ensure page 0 text layer is loaded before selecting.
    app.tab.viewer.select_all();
    settle(&mut app, |a| a.tab.viewer.selected_text_preview().is_some());

    let prev_outline_len = app.document().unwrap().outline.len();
    let _ = app.update(Message::Viewer(Interaction::ContextMenu {
        at: Point::new(200.0, 200.0),
        window_at: Point::new(400.0, 300.0),
    }));
    assert!(matches!(
        app.context_menu,
        Some(ui::context_menu::ContextMenu::TextSelection { .. })
    ));

    // Add selected text to outline -> marks dirty and appends outline entry.
    let _ = app.update(Message::ContextMenuAction(
        ui::context_menu::Action::AddOutline,
    ));
    assert!(app.context_menu.is_none());
    assert!(app.is_dirty());
    assert_eq!(app.document().unwrap().outline.len(), prev_outline_len + 1);
    let added_title = app
        .document()
        .unwrap()
        .outline
        .last()
        .unwrap()
        .title
        .clone();
    assert!(!added_title.is_empty());

    // Re-select and apply underline markup via context menu.
    app.tab.viewer.select_all();
    let _ = app.update(Message::Viewer(Interaction::ContextMenu {
        at: Point::new(200.0, 200.0),
        window_at: Point::new(400.0, 300.0),
    }));
    let _ = app.update(Message::ContextMenuAction(
        ui::context_menu::Action::Underline,
    ));
    assert!(app.tab.annotation.has_any_annotations());

    // Save to a temporary PDF and verify the new outline survives a fresh open!
    let saved =
        std::env::temp_dir().join(format!("folio-outline-persist-{}.pdf", std::process::id()));
    let doc_id = app.document().unwrap().id;
    let _ = app.update(Message::SaveTo {
        doc: doc_id,
        serial: app.jobs.dialog_serial,
        path: Some(saved.clone()),
    });
    settle(&mut app, |a| !a.document_busy() && !a.is_dirty());
    assert!(saved.is_file());

    let (mut reopened, _) = App::boot(Options {
        file: Some(saved.clone()),
        ..Options::default()
    });
    settle(&mut reopened, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    assert!(
        reopened
            .document()
            .unwrap()
            .outline
            .iter()
            .any(|item| item.title == added_title),
        "expected saved outline item {added_title:?} after reopening PDF"
    );
    let _ = std::fs::remove_file(saved);
}

#[test]
fn manual_expand_and_word_style_auto_expand_margin_note_end_to_end() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some() && a.tab.viewer.is_complete()
    });
    let orig_w = app.document().unwrap().pages[0].width;
    let orig_h = app.document().unwrap().pages[0].height;
    let orig_zoom = app.tab.viewer.zoom();

    // 1. Trigger Word-style AddNote from selected text -> automatically widens page 0 on the right
    //    while preserving text zoom and opening an inline MarginNote editor.
    app.tab.viewer.select_all();
    settle(&mut app, |a| a.tab.viewer.selected_text_preview().is_some());
    let _ = app.update(Message::Viewer(Interaction::ContextMenu {
        at: Point::new(200.0, 200.0),
        window_at: Point::new(400.0, 300.0),
    }));
    let _ = app.update(Message::ContextMenuAction(
        ui::context_menu::Action::AddNote,
    ));
    settle(&mut app, |a| !a.document_busy());

    let widened_w = app.document().unwrap().pages[0].width;
    let widened_h = app.document().unwrap().pages[0].height;
    assert!(
        widened_w > orig_w + 150.0,
        "expected page width to expand by >= 150pt (orig={orig_w}, widened={widened_w})"
    );
    assert!(
        (widened_h - orig_h).abs() < 1.0,
        "page height must stay unchanged on right-only expansion"
    );
    assert!(
        (app.tab.viewer.zoom() - orig_zoom).abs() < 0.02,
        "auto-expand for margin note should preserve reader zoom"
    );
    assert!(
        app.tab.annotation.is_text_editing(),
        "MarginNote inline editor should open automatically after expansion"
    );

    // Type note content and commit -> first MarginNote is committed in the right margin.
    let _ = app.update(Message::Annotation(
        crate::annotation::AnnotationMessage::TextEditAction(
            iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('A')),
        ),
    ));
    let _ = app.update(Message::Annotation(
        crate::annotation::AnnotationMessage::TextEditSubmit,
    ));
    let anns_after_first = app.tab.annotation.page_annotations(0).unwrap();
    assert_eq!(anns_after_first.len(), 1);
    let first_y0 = match &anns_after_first[0].shape {
        crate::annotation::model::Shape::MarginNote { box_a, quads, .. } => {
            assert!(!quads.is_empty());
            assert!(
                box_a.x >= 1.0,
                "card should sit in the expanded right margin"
            );
            box_a.y
        }
        other => panic!("expected MarginNote, got {other:?}"),
    };

    // 2. Adding a second MarginNote on the same page must NOT widen it again and must
    //    stack below the first note without overlap!
    app.tab.viewer.select_all();
    settle(&mut app, |a| a.tab.viewer.selected_text_preview().is_some());
    let _ = app.update(Message::Viewer(Interaction::ContextMenu {
        at: Point::new(200.0, 200.0),
        window_at: Point::new(400.0, 300.0),
    }));
    let _ = app.update(Message::ContextMenuAction(
        ui::context_menu::Action::AddNote,
    ));
    assert!(
        !app.document_busy(),
        "second margin note on already-widened page must open immediately without re-widening"
    );
    assert!((app.document().unwrap().pages[0].width - widened_w).abs() < 0.5);
    let _ = app.update(Message::Annotation(
        crate::annotation::AnnotationMessage::TextEditAction(
            iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('B')),
        ),
    ));
    let _ = app.update(Message::Annotation(
        crate::annotation::AnnotationMessage::TextEditSubmit,
    ));
    let anns_after_second = app.tab.annotation.page_annotations(0).unwrap();
    assert_eq!(anns_after_second.len(), 2);
    let (second_x0, second_y0) = match &anns_after_second[1].shape {
        crate::annotation::model::Shape::MarginNote { box_a, .. } => (box_a.x, box_a.y),
        other => panic!("expected second MarginNote, got {other:?}"),
    };
    assert!(
        (second_y0 - first_y0).abs() < 0.02 && second_x0 >= 1.0,
        "second margin note ({second_x0}, {second_y0}) should stay aligned on the right slot (allowing overlap with first at y={first_y0})"
    );

    // 3. Moving a MarginNote shifts box_a/box_b while keeping source `quads` anchored in place!
    let view = app.annotation_page_view(0).unwrap();
    let paper = view.paper_frame();
    let moved = anns_after_second[0].translated(paper, 0.02, 0.05);
    match (&anns_after_second[0].shape, &moved.shape) {
        (
            crate::annotation::model::Shape::MarginNote {
                quads: q1,
                box_a: a1,
                ..
            },
            crate::annotation::model::Shape::MarginNote {
                quads: q2,
                box_a: a2,
                ..
            },
        ) => {
            assert_eq!(
                q1, q2,
                "source highlight quads must stay anchored when moving note card"
            );
            assert!((a2.y - a1.y - 0.05).abs() < 1e-4);
        }
        _ => unreachable!(),
    }

    // 4. Save widened PDF and reopen -> page_margin_splits persists so adding another note
    //    after reopen STILL does not widen the page a second time!
    let saved = std::env::temp_dir().join(format!(
        "folio-margin-note-expand-{}.pdf",
        std::process::id()
    ));
    let doc_id = app.document().unwrap().id;
    let _ = app.update(Message::SaveTo {
        doc: doc_id,
        serial: app.jobs.dialog_serial,
        path: Some(saved.clone()),
    });
    settle(&mut app, |a| !a.document_busy() && !a.is_dirty());
    assert!(saved.is_file());

    let (mut reopened, _) = App::boot(Options {
        file: Some(saved.clone()),
        ..Options::default()
    });
    settle(&mut reopened, |a| {
        a.tab.opening.is_none()
            && a.document().is_some()
            && a.tab.annotation.saved_margin_split(0).is_some()
    });
    let reopened_w = reopened.document().unwrap().pages[0].width;
    assert!(
        (reopened_w - widened_w).abs() < 1.5,
        "reopened PDF should keep widened page width (expected {widened_w}, got {reopened_w})"
    );
    let _ = std::fs::remove_file(saved);
}

#[test]
fn sidebar_multi_select_context_menu_gap_insert_and_export_page_refinement() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    let initial_pages = app.tab.viewer.page_count();
    assert!(initial_pages >= 3, "fixture should have at least 3 pages");

    // 1. Ctrl-select page 0 and page 2 in the sidebar -> target_slots reflects [0, 2].
    let _ = app.update(Message::SidebarPageClicked { source: 0 });
    let _ = app.update(Message::SidebarPageSelect {
        source: 2,
        modifiers: keyboard::Modifiers::COMMAND,
    });
    assert_eq!(app.target_slots(), vec![0, 2]);

    // 2. Right-click page 2 -> preserves multi-selection and opens SidebarPage menu.
    let _ = app.update(Message::SidebarPageContextMenu {
        source: 2,
        window_at: Point::new(80.0, 220.0),
    });
    assert!(matches!(
        app.context_menu,
        Some(ui::context_menu::ContextMenu::SidebarPage { ref slots, can_delete: true, .. })
            if slots == &[0, 2]
    ));

    // 3. Export selected pages from sidebar menu -> opens Export dialog pre-filled with "1, 3".
    let _ = app.update(Message::ContextMenuAction(
        ui::context_menu::Action::ExportPages,
    ));
    let dlg = app.dialog.as_ref().expect("export dialog should open");
    assert_eq!(dlg.scope, dialog::ExportScope::Selected);
    assert_eq!(dlg.selected_pages, vec![0, 2]);
    assert_eq!(dlg.range_input, "1, 3");

    // 4. Refine selection inside Export dialog: toggle page 1 -> "1-3", then edit range box -> [1, 2].
    let _ = app.update(Message::DialogToggleExportPage(1));
    let dlg = app.dialog.as_ref().unwrap();
    assert_eq!(dlg.selected_pages, vec![0, 1, 2]);
    assert_eq!(dlg.range_input, "1-3");

    let _ = app.update(Message::DialogPageRangeInput("2-3".into()));
    let dlg = app.dialog.as_ref().unwrap();
    assert_eq!(dlg.selected_pages, vec![1, 2]);

    let _ = app.update(Message::DialogExportPagesPreset(
        dialog::PageSelectionPreset::Odd,
    ));
    let dlg = app.dialog.as_ref().unwrap();
    assert!(dlg.selected_pages.iter().all(|p| p % 2 == 0));
    let _ = app.update(Message::DialogClose);
    app.dialog = None;

    // 5. Click gap between page 1 and page 2 -> opens lightweight 2-option PageInsert popover,
    //    then insert blank page at slot 1.
    let _ = app.update(Message::SidebarGapClicked {
        slot: 1,
        window_at: Point::new(90.0, 160.0),
    });
    assert!(matches!(
        app.context_menu,
        Some(ui::context_menu::ContextMenu::PageInsert { slot: 1, .. })
    ));
    let _ = app.update(Message::ContextMenuAction(
        ui::context_menu::Action::InsertBlankAt(1),
    ));
    settle(&mut app, |a| !a.document_busy());
    assert_eq!(app.tab.viewer.page_count(), initial_pages + 1);
}

#[test]
fn tab_bar_dropdown_mode_caps_five_eases_under_400ms_and_bubbles_to_slot_five() {
    use crate::app::tabs::TabSlot;
    use crate::preferences::TabBarMode;

    let (mut app, _) = App::boot(Options {
        chrome: Some(theme::ChromeStyle::Windows),
        ..Options::default()
    });
    assert_eq!(app.hidden.tab_bar_mode, TabBarMode::DropdownLimit);

    app.tab_slots = (1..=7)
        .map(|i| TabSlot::demo(format!("paper-{i}.pdf"), false))
        .collect();
    app.active_tab = 0;

    // 1. Hovering the overflow chevron starts a fast ease_out_cubic tween (< 400ms).
    let _ = app.update(Message::TabOverflowHover(true));
    assert_eq!(
        app.tab_overflow_motion.easing,
        crate::motion::Easing::EaseOutCubic
    );
    assert!(
        app.tab_overflow_motion.duration < Duration::from_millis(400),
        "dropdown duration must be strictly under 400ms"
    );
    let mid = app.tab_overflow_motion.started + Duration::from_millis(130);
    let _ = app.update(Message::Animate(mid));
    assert!(
        app.tab_overflow_motion.value > 0.7,
        "ease_out_cubic at halfway should already pass 0.7, got {}",
        app.tab_overflow_motion.value
    );
    let end = app.tab_overflow_motion.started + Duration::from_millis(300);
    let _ = app.update(Message::Animate(end));
    assert!((app.tab_overflow_motion.value - 1.0).abs() < 1e-4);

    // 2. Dropdown UI renders ONLY the 6th+ collapsed PDFs ("paper-6.pdf", "paper-7.pdf").
    let size = Size::new(1360.0, 870.0);
    {
        let dropdown =
            ui::tabs::overflow_dropdown_view(&app, size).expect("dropdown should render");
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            dropdown,
        );
        assert!(ui.find("paper-6.pdf").is_ok());
        assert!(ui.find("paper-7.pdf").is_ok());
        assert!(ui.find("paper-1.pdf").is_err());
        assert!(ui.find("paper-5.pdf").is_err());
    }

    // 3. Selecting the 7th PDF (index 6) activates it AND bubbles it into top-bar slot 5 (index 4).
    let _ = app.update(Message::TabOverflowSelect(6));
    assert_eq!(app.active_tab, 4);
    assert_eq!(app.tab_slots[4].title, "paper-7.pdf");
    assert_eq!(app.tab_slots[5].title, "paper-5.pdf");
    assert_eq!(app.tab_slots[6].title, "paper-6.pdf");
    assert_eq!(app.tab_overflow_motion.to, 0.0);

    // 4. Switching to ClassicInline disables the dropdown overlay while keeping all tabs intact.
    let _ = app.update(Message::SetTabBarMode(TabBarMode::ClassicInline));
    assert_eq!(app.hidden.tab_bar_mode, TabBarMode::ClassicInline);
    assert!(ui::tabs::overflow_dropdown_view(&app, size).is_none());
}

#[test]
fn overflow_dropdown_drag_to_first_slot_and_main_canvas() {
    use super::tabs::TabSlot;
    let (mut app, _) = App::boot(Options {
        demo_tabs: true,
        chrome: Some(theme::ChromeStyle::Windows),
        window_size: Some(Size::new(1360.0, 870.0)),
        ..Options::default()
    });
    app.tab_slots = (1..=7)
        .map(|i| TabSlot::demo(format!("paper-{i}.pdf"), false))
        .collect();
    app.active_tab = 0;

    // 1. Long-press 7th tab (index 6) in overflow dropdown and drag to slot 0 (1st position).
    let bar = ui::tabs::bar_rect(&app, 1360.0);
    let _ = app.update(Message::TabOverflowPress(6));
    let _ = app.update(Message::TabDragMove(Point::new(
        bar.x + 200.0,
        bar.y + 80.0,
    )));
    let _ = app.update(Message::TabDragMove(Point::new(bar.x + 12.0, bar.y + 12.0)));
    assert_eq!(
        app.tab_drag.and_then(|d| d.overflow_target_slot),
        Some(0),
        "dragging over 1st top-bar slot should preview slot 0"
    );
    let _ = app.update(Message::TabDragRelease);

    assert_eq!(app.active_tab, 0);
    assert_eq!(app.tab_slots[0].title, "paper-7.pdf");
    assert_eq!(app.tab_slots[1].title, "paper-1.pdf");
    assert_eq!(app.tab_slots[4].title, "paper-4.pdf");
    // Former 5th tab ("paper-5.pdf") naturally shifted into index 5 (overflow dropdown).
    assert_eq!(app.tab_slots[5].title, "paper-5.pdf");

    // 2. Dragging an overflow tab onto the main reader canvas switches to it in slot 5 (index 4).
    let _ = app.update(Message::TabOverflowPress(6)); // "paper-6.pdf"
    let _ = app.update(Message::TabDragMove(Point::new(
        bar.x + 200.0,
        bar.y + 80.0,
    )));
    let _ = app.update(Message::TabDragMove(Point::new(680.0, 440.0)));
    assert_eq!(app.tab_drag.and_then(|d| d.overflow_target_slot), None);
    let _ = app.update(Message::TabDragRelease);

    assert_eq!(app.active_tab, 4);
    assert_eq!(app.tab_slots[4].title, "paper-6.pdf");
    assert_eq!(app.tab_slots[5].title, "paper-4.pdf");
}

#[test]
fn context_menus_survive_harmless_background_messages_and_live_right_click() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        window_size: Some(Size::new(1360.0, 870.0)),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some()
    });
    app.sidebar.open = true;
    app.motion.sidebar.value = 1.0;
    app.motion.sidebar.target = 1.0;

    // 1. Sidebar right-click menu survives ModifiersChanged, SidebarPagesFrame, and TabHover.
    let _ = app.update(Message::SidebarPageContextMenu {
        source: 0,
        window_at: Point::new(100.0, 240.0),
    });
    assert!(matches!(
        app.context_menu,
        Some(ui::context_menu::ContextMenu::SidebarPage { .. })
    ));
    let _ = app.update(Message::Key(keyboard::Event::ModifiersChanged(
        keyboard::Modifiers::default(),
    )));
    let _ = app.update(Message::SidebarPagesFrame {
        size: Size::new(220.0, 600.0),
        bounds: Rectangle::new(Point::new(12.0, 110.0), Size::new(220.0, 600.0)),
        animating: false,
    });
    let _ = app.update(Message::TabHover {
        index: 0,
        hovered: false,
    });
    let _ = app.update(Message::WindowFocus(true));
    assert!(
        matches!(
            app.context_menu,
            Some(ui::context_menu::ContextMenu::SidebarPage { .. })
        ),
        "harmless background events must not dismiss an active context menu"
    );

    // 2. Real iced_test Simulator right-click on sidebar thumbnail emits SidebarPageContextMenu.
    let _ = app.update(Message::Escape);
    assert!(app.context_menu.is_none());
    let mut ui = iced_test::Simulator::with_size(
        iced::Settings::default(),
        Size::new(1360.0, 870.0),
        app.view(),
    );
    ui.point_at(Point::new(100.0, 220.0));
    ui.simulate([iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
        iced::mouse::Button::Right,
    ))]);
    let msgs: Vec<_> = ui.into_messages().collect();
    assert!(
        msgs.iter()
            .any(|m| matches!(m, Message::SidebarPageContextMenu { .. })),
        "live right-click on sidebar thumbnail must publish SidebarPageContextMenu: {msgs:?}"
    );
}

#[test]
fn polygon_shift_click_commits_constrained_horizontal_or_vertical_vertex() {
    let mut state = crate::annotation::AnnotationState::default();
    state.mode_open = true;
    let _ = state.update(AnnotationMessage::SelectTool(
        crate::annotation::tool::ToolId::Polygon,
    ));
    let view = crate::annotation::geometry::PageView::new(
        Rectangle::new(Point::ORIGIN, Size::new(600.0, 800.0)),
        Size::new(600.0, 800.0),
        0,
        crate::engine::NormalizedCrop::FULL,
    );
    let hit = |x: f32, y: f32| crate::annotation::state::make_page_hit(0, view, Point::new(x, y));

    let _ = state.pointer_down_with_mods(hit(100.0, 200.0), false, false, false);
    // Slightly off-horizontal cursor (300, 212) while holding Shift -> must lock y == 200.
    let _ = state.pointer_down_with_mods(hit(300.0, 212.0), false, false, true);
    let draft = state.multipoint_draft_on(0).expect("active polygon draft");
    assert_eq!(draft.points.len(), 2);
    let p0 = view.paper_norm_to_screen(draft.points[0]);
    let p1 = view.paper_norm_to_screen(draft.points[1]);
    assert!(
        (p1.y - p0.y).abs() < 0.5,
        "Shift-constrained polygon vertex must stay strictly horizontal: p0={p0:?}, p1={p1:?}"
    );
}

#[test]
fn text_underline_hugs_glyph_bottom_and_horizontal_scrollbar_tracks_wide_pages() {
    let tf = crate::annotation::geometry::PaperFrame {
        rect: Rectangle::new(Point::ORIGIN, Size::new(600.0, 800.0)),
        page_points: Size::new(600.0, 800.0),
    };
    let a = crate::annotation::geometry::NormPoint::new(0.1, 0.2);
    let b = crate::annotation::geometry::NormPoint::new(0.4, 0.22);
    let raw = crate::annotation::paths::text_markup_rect_screen(a, b, tf);
    let (hl_rect, _) = crate::annotation::paths::highlight_quad_screen(a, b, tf, 1.0);
    let ul_y = crate::annotation::paths::text_underline_y(raw, 1.0, false);
    let sq_y = crate::annotation::paths::text_underline_y(raw, 1.0, true);
    assert!(
        ul_y < raw.y + raw.height && ul_y < hl_rect.y + hl_rect.height - 1.5,
        "underline must sit tucked against the glyph bottom, not below highlight padding"
    );
    assert!(
        sq_y < raw.y + raw.height && sq_y < hl_rect.y + hl_rect.height - 1.5,
        "squiggly must sit tucked against the glyph bottom"
    );

    // Horizontal scrolling works when zoomed wider than viewport.
    let mut viewer = crate::ui::viewer::Viewer::default();
    viewer.set_viewport(Size::new(500.0, 700.0));
    viewer.set_document(Arc::new(crate::engine::DocInfo {
        id: 1,
        path: PathBuf::new(),
        title: String::new(),
        pages: vec![
            crate::engine::PageSize {
                width: 600.0,
                height: 800.0,
            };
            2
        ],
        outline: Vec::new(),
    }));
    viewer.zoom_to(2.0, None);
    viewer.scroll_x_to_fraction(1.0);
    assert!(viewer.scroll_x() > 100.0);
    viewer.scroll_x_to_fraction(0.0);
    assert!(viewer.scroll_x().abs() < 1.0);
}

#[test]
fn font_choice_roundtrips_json_and_updates_active_text_annotation() {
    use crate::annotation::model::{AnnotationStyle, FontChoice, available_font_choices};

    let choices = available_font_choices();
    assert!(!choices.is_empty());
    assert_eq!(choices[0], FontChoice::DEFAULT);

    // Default font omits `font_family` in JSON for backward compatibility.
    let default_style = AnnotationStyle::default_text();
    let json_default = serde_json::to_string(&default_style).unwrap();
    assert!(!json_default.contains("font_family"));
    let back_default: AnnotationStyle = serde_json::from_str(&json_default).unwrap();
    assert_eq!(back_default.font_family, FontChoice::DEFAULT);

    // Custom font survives serialization cleanly.
    let mut custom_style = AnnotationStyle::default_text();
    custom_style.font_family = FontChoice::custom("Times New Roman");
    let json_custom = serde_json::to_string(&custom_style).unwrap();
    assert!(json_custom.contains("Times New Roman"));
    let back_custom: AnnotationStyle = serde_json::from_str(&json_custom).unwrap();
    assert_eq!(
        back_custom.font_family,
        FontChoice::custom("Times New Roman")
    );

    // Updating font via AnnotationMessage mutates active Text tool preset.
    let mut ann_state = AnnotationState::default();
    ann_state.update(AnnotationMessage::SelectTool(ToolId::Text));
    ann_state.update(AnnotationMessage::SetFontFamily(FontChoice::custom(
        "Georgia",
    )));
    assert_eq!(
        ann_state.style_for(ToolId::Text).font_family,
        FontChoice::custom("Georgia")
    );
}

#[test]
fn outline_inserts_by_page_and_vertical_top_renames_and_reorders_freely() {
    use crate::app::update::input::{insert_outline_item_by_page, reorder_outline_item};

    let mut outline = vec![
        engine::OutlineItem {
            title: "Ch1".into(),
            depth: 0,
            page: Some(0),
            top: Some(50.0),
        },
        engine::OutlineItem {
            title: "Ch2 Top".into(),
            depth: 0,
            page: Some(2),
            top: Some(100.0),
        },
        engine::OutlineItem {
            title: "Ch2 Bottom".into(),
            depth: 0,
            page: Some(2),
            top: Some(500.0),
        },
        engine::OutlineItem {
            title: "Ch3".into(),
            depth: 0,
            page: Some(5),
            top: Some(80.0),
        },
    ];

    // Adding a bookmark at y=280 on page 2 inserts BETWEEN Ch2 Top (100) and Ch2 Bottom (500)!
    let idx_mid = insert_outline_item_by_page(
        &mut outline,
        engine::OutlineItem {
            title: "Ch2 Middle".into(),
            depth: 0,
            page: Some(2),
            top: Some(280.0),
        },
    );
    assert_eq!(idx_mid, 2);
    assert_eq!(outline[2].title, "Ch2 Middle");
    assert_eq!(outline[3].title, "Ch2 Bottom");

    // Adding another bookmark lower on page 2 (y=680) lands after Ch2 Bottom.
    let idx_low = insert_outline_item_by_page(
        &mut outline,
        engine::OutlineItem {
            title: "Ch2 Footer".into(),
            depth: 0,
            page: Some(2),
            top: Some(680.0),
        },
    );
    assert_eq!(idx_low, 4);

    // Free dragging works both within the same page AND across any pages in the list.
    assert!(reorder_outline_item(&mut outline, 4, 2));
    assert_eq!(outline[2].title, "Ch2 Footer");
    assert!(reorder_outline_item(&mut outline, 2, 0));
    assert_eq!(outline[0].title, "Ch2 Footer");

    // Live rename + AddCurrentPageOutline opens the Outline sidebar tab automatically.
    let (mut app, _) = App::boot(Options::default());
    app.open(fixture_path());
    settle(&mut app, |a| a.document().is_some());
    app.apply_outline_update(outline);
    let _ = app.update(Message::OutlineRenameStart(0));
    let _ = app.update(Message::OutlineRenameInput("Renamed Bookmark".into()));
    let _ = app.update(Message::OutlineRenameCommit);
    assert_eq!(app.document().unwrap().outline[0].title, "Renamed Bookmark");
    assert!(app.tab.outline_dirty);

    app.sidebar.open = false;
    app.sidebar.tab = ui::sidebar::Tab::Pages;
    let _ = app.update(Message::AddCurrentPageOutline);
    assert!(app.sidebar.open);
    assert_eq!(app.sidebar.tab, ui::sidebar::Tab::Outline);
}

#[test]
fn margin_note_card_translation_remaps_leader_control_points_elastically_without_offpage_whip() {
    use crate::annotation::geometry::NormPoint;
    use crate::annotation::model::{AnchorSide, Annotation, AnnotationId, AnnotationStyle, Shape};

    let orig_quad = (NormPoint::new(0.20, 0.48), NormPoint::new(0.50, 0.52));
    // Control point midway between highlight right (0.50) and card left (0.72), slightly arched upward.
    let orig_cp = NormPoint::new(0.61, 0.45);
    let ann = Annotation {
        id: AnnotationId(88),
        shape: Shape::MarginNote {
            quads: vec![orig_quad],
            box_a: NormPoint::new(0.72, 0.44),
            box_b: NormPoint::new(0.95, 0.56),
            content: "批注内容".into(),
            control_points: vec![orig_cp],
            highlight_side: AnchorSide::Auto,
            box_side: AnchorSide::Auto,
        },
        style: AnnotationStyle::default_margin_note(),
        rotation: 0.0,
    };

    let tf = crate::annotation::geometry::PaperFrame::identity(
        iced::Rectangle::new(Point::ORIGIN, Size::new(500.0, 500.0)),
        Size::new(500.0, 500.0),
    );
    // Drag card far left across the text into the left margin (dx = -0.68 -> card x=[0.04, 0.27]).
    // With chord remapping, the control point MUST stay naturally between highlight & card, NEVER off-page (< 0).
    let moved_left = ann.translated(tf, -0.68, 0.0);
    match moved_left.shape {
        Shape::MarginNote {
            quads,
            box_a,
            control_points,
            ..
        } => {
            assert_eq!(quads, vec![orig_quad]);
            assert!((box_a.x - 0.04).abs() < 1e-4);
            assert_eq!(control_points.len(), 1);
            assert!(
                control_points[0].x >= 0.10 && control_points[0].x <= 0.35,
                "control point should stay smoothly between highlight and card, got {:?}",
                control_points[0]
            );
            assert!(
                control_points[0].y < 0.50,
                "upward arc orientation should remain consistent, got {:?}",
                control_points[0]
            );
        }
        other => panic!("expected MarginNote, got {other:?}"),
    }

    // Drag card downward (dy = +0.20): control point moves partway down cleanly along the diagonal.
    let moved_down = ann.translated(tf, 0.0, 0.20);
    match moved_down.shape {
        Shape::MarginNote { control_points, .. } => {
            assert_eq!(control_points.len(), 1);
            assert!(control_points[0].y > orig_cp.y && control_points[0].y < 0.65);
        }
        other => panic!("expected MarginNote, got {other:?}"),
    }
}

#[test]
fn viewer_blank_context_menu_offers_fit_width_fit_page_and_expand() {
    let (mut app, _) = App::boot(Options::default());
    app.open(fixture_path());
    settle(&mut app, |a| a.document().is_some());

    let _ = app.update(Message::Viewer(ui::viewer::Interaction::ContextMenu {
        at: Point::new(120.0, 120.0),
        window_at: Point::new(220.0, 220.0),
    }));
    assert!(matches!(
        app.context_menu,
        Some(ui::context_menu::ContextMenu::ViewerPage { .. })
    ));

    let _ = app.update(Message::ContextMenuAction(
        ui::context_menu::Action::FitPage,
    ));
    assert!(app.context_menu.is_none());
    assert_eq!(app.tab.viewer.fit(), ui::viewer::Fit::Page);

    let _ = app.update(Message::Viewer(ui::viewer::Interaction::ContextMenu {
        at: Point::new(120.0, 120.0),
        window_at: Point::new(220.0, 220.0),
    }));
    let _ = app.update(Message::ContextMenuAction(
        ui::context_menu::Action::FitWidth,
    ));
    assert_eq!(app.tab.viewer.fit(), ui::viewer::Fit::Width);

    let _ = app.update(Message::Viewer(ui::viewer::Interaction::ContextMenu {
        at: Point::new(120.0, 120.0),
        window_at: Point::new(220.0, 220.0),
    }));
    let _ = app.update(Message::ContextMenuAction(
        ui::context_menu::Action::ExpandPages,
    ));
    assert!(app.tab.expand.is_some());
}

#[test]
fn sidebar_delete_pages_and_insert_blank_dialogs_configure_cleanly() {
    let (mut app, _) = App::boot(Options::default());
    app.open(fixture_path());
    settle(&mut app, |a| a.document().is_some());
    let total = app.tab.viewer.page_count();
    assert!(total >= 2);

    // Delete multi-pages dialog initializes with current page and updates range input.
    let _ = app.update(Message::ShowDeletePagesDialog);
    let dlg = app.dialog.as_ref().expect("delete pages dialog");
    assert_eq!(dlg.kind, ui::dialog::Kind::DeletePages);
    assert_eq!(dlg.selected_pages, vec![0]);

    let _ = app.update(Message::DialogPageRangeInput("1, 2".into()));
    assert_eq!(app.dialog.as_ref().unwrap().selected_pages, vec![0, 1]);
    let _ = app.update(Message::DialogClose);

    // Insert blank pages dialog supports custom position, count, and paper size.
    let _ = app.update(Message::ShowInsertBlankDialog);
    let dlg = app.dialog.as_ref().expect("insert blank dialog");
    assert_eq!(dlg.kind, ui::dialog::Kind::InsertBlankPages);
    assert_eq!(dlg.blank_count, 1);

    let _ = app.update(Message::DialogBlankPosition(
        ui::dialog::BlankInsertPosition::BeforeCurrent,
    ));
    let _ = app.update(Message::DialogBlankCount(3));
    let _ = app.update(Message::DialogBlankPaper(
        ui::dialog::BlankPaperSize::A4Landscape,
    ));
    let dlg = app.dialog.as_ref().unwrap();
    assert_eq!(
        dlg.blank_position,
        ui::dialog::BlankInsertPosition::BeforeCurrent
    );
    assert_eq!(dlg.blank_count, 3);
    assert_eq!(dlg.blank_paper, ui::dialog::BlankPaperSize::A4Landscape);
}

#[test]
fn highlight_preset_colors_customizable_via_hsv_hex_and_reset() {
    let (mut app, _) = App::boot(Options::default());
    let orig = app.highlight_colors[0];
    let _ = app.update(Message::SelectHighlightPresetSlot(0));
    assert_eq!(app.highlight_editor_slot, Some(0));

    let _ = app.update(Message::HighlightPresetHexInput {
        index: 0,
        hex: "#12AB34".into(),
    });
    assert_ne!(app.highlight_colors[0], orig);
    assert_eq!(
        crate::annotation::color::rgba_to_hex(app.highlight_colors[0]),
        "#12AB34"
    );

    let _ = app.update(Message::SetHighlightPresetHsv {
        index: 1,
        h: 210.0,
        s: 0.8,
        v: 0.9,
    });
    assert_ne!(
        app.highlight_colors[1],
        crate::preferences::DEFAULT_HIGHLIGHT_COLORS[1]
    );

    let _ = app.update(Message::ResetHighlightPresetColors);
    assert_eq!(
        app.highlight_colors,
        crate::preferences::DEFAULT_HIGHLIGHT_COLORS
    );
}

#[test]
fn margin_note_four_way_anchors_leader_curve_and_highlight_resize() {
    use crate::annotation::geometry::{NormPoint, PageView};
    use crate::annotation::interaction::{PointerMods, SelectionHandle, hit_selection_handle};
    use crate::annotation::model::{
        AnchorSide, Annotation, Shape, margin_note_card_layout, margin_note_leader_geometry,
    };

    // Legacy JSON without new fields deserializes cleanly.
    let legacy = r#"{"id":1,"shape":{"MarginNote":{"quads":[[{"x":0.1,"y":0.2},{"x":0.4,"y":0.23}]],"box_a":{"x":0.7,"y":0.2},"box_b":{"x":0.95,"y":0.32},"content":"Note"}},"style":{"color":[0.95,0.6,0.1,1.0],"stroke_width":1.5,"opacity":1.0,"fill_enabled":false,"fill_color":[0.95,0.6,0.1,1.0],"font_size":11.5}}"#;
    let parsed: Annotation = serde_json::from_str(legacy).unwrap();
    let Shape::MarginNote {
        control_points,
        highlight_side,
        box_side,
        ..
    } = &parsed.shape
    else {
        panic!("expected MarginNote");
    };
    assert!(control_points.is_empty());
    assert_eq!(*highlight_side, AnchorSide::Auto);
    assert_eq!(*box_side, AnchorSide::Auto);

    let view = PageView::new(
        Rectangle::new(Point::ORIGIN, Size::new(800.0, 1000.0)),
        Size::new(800.0, 1000.0),
        0,
        engine::NormalizedCrop::FULL,
    );
    let paper = view.paper_frame();

    let mut state = AnnotationState::default();
    state.mode_open = true;
    state.begin_margin_note(
        0,
        view,
        vec![(NormPoint::new(0.10, 0.25), NormPoint::new(0.45, 0.28))],
        0.70,
        0.98,
    );
    state.update(AnnotationMessage::TextEditAction(
        iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('X')),
    ));
    assert!(state.commit_text_edit());
    let ann_id = state.selected_on(0).unwrap();
    let ann = state.selected_annotation().unwrap().clone();

    let Shape::MarginNote {
        quads,
        box_a,
        box_b,
        content,
        control_points,
        highlight_side,
        box_side,
    } = &ann.shape
    else {
        panic!("expected MarginNote");
    };
    let (card, _, _) = margin_note_card_layout(*box_a, *box_b, content, ann.style, paper);
    let leader = margin_note_leader_geometry(
        quads,
        card,
        control_points,
        *highlight_side,
        *box_side,
        paper,
    )
    .unwrap();

    // 1. Drag highlight-side leader endpoint to TOP of highlight region.
    assert_eq!(
        hit_selection_handle(
            &ann,
            paper.screen_to_vis(leader.start),
            paper,
            paper.page_points,
            false
        ),
        Some(SelectionHandle::MarginLeaderStart)
    );
    let hit_start = crate::annotation::state::make_page_hit(0, view, leader.start);
    assert!(
        state
            .pointer_down_with_mods(hit_start, false, false, false)
            .consumed
    );
    let hl_top = Point::new(
        leader.highlight_bounds.center_x(),
        leader.highlight_bounds.y - 4.0,
    );
    state.pointer_drag_with_target(hl_top, view, None, PointerMods::default());
    assert!(state.pointer_up().recorded_edit);

    // 2. Drag box-side leader endpoint to BOTTOM of comment card.
    let ann2 = state.selected_annotation().unwrap().clone();
    let Shape::MarginNote {
        quads,
        box_a,
        box_b,
        content,
        control_points,
        highlight_side,
        box_side,
    } = &ann2.shape
    else {
        panic!("expected MarginNote");
    };
    assert_eq!(*highlight_side, AnchorSide::Top);
    let (card, _, _) = margin_note_card_layout(*box_a, *box_b, content, ann2.style, paper);
    let leader2 = margin_note_leader_geometry(
        quads,
        card,
        control_points,
        *highlight_side,
        *box_side,
        paper,
    )
    .unwrap();
    let hit_end = crate::annotation::state::make_page_hit(0, view, leader2.end);
    assert!(
        state
            .pointer_down_with_mods(hit_end, false, false, false)
            .consumed
    );
    let card_bottom = Point::new(card.center_x(), card.y + card.height + 6.0);
    state.pointer_drag_with_target(card_bottom, view, None, PointerMods::default());
    assert!(state.pointer_up().recorded_edit);

    // 3. Insert a leader bend control point by dragging the `+` midpoint handle.
    let ann3 = state.selected_annotation().unwrap().clone();
    let Shape::MarginNote {
        quads,
        box_a,
        box_b,
        content,
        control_points,
        highlight_side,
        box_side,
    } = &ann3.shape
    else {
        panic!("expected MarginNote");
    };
    assert_eq!(*box_side, AnchorSide::Bottom);
    let (card, _, _) = margin_note_card_layout(*box_a, *box_b, content, ann3.style, paper);
    let leader3 = margin_note_leader_geometry(
        quads,
        card,
        control_points,
        *highlight_side,
        *box_side,
        paper,
    )
    .unwrap();
    let mid = leader3.segment_midpoints()[0];
    let hit_mid = crate::annotation::state::make_page_hit(0, view, mid);
    assert!(
        state
            .pointer_down_with_mods(hit_mid, false, false, false)
            .consumed
    );
    state.pointer_drag_with_target(
        Point::new(mid.x, mid.y - 60.0),
        view,
        None,
        PointerMods::default(),
    );
    assert!(state.pointer_up().recorded_edit);

    let ann4 = state.selected_annotation().unwrap().clone();
    let Shape::MarginNote { control_points, .. } = &ann4.shape else {
        panic!("expected MarginNote");
    };
    assert_eq!(control_points.len(), 1);

    // 4. Lengthen highlight quads via update_margin_highlight_quads.
    state.update_margin_highlight_quads(
        0,
        ann_id,
        vec![(NormPoint::new(0.10, 0.25), NormPoint::new(0.62, 0.28))],
    );
    let ann5 = state.selected_annotation().unwrap();
    let Shape::MarginNote { quads, .. } = &ann5.shape else {
        panic!("expected MarginNote");
    };
    assert!((quads[0].1.x - 0.62).abs() < 1e-4);
}

#[test]
fn margin_note_only_widens_again_when_box_moved_outside_page() {
    use crate::annotation::geometry::NormPoint;

    let (mut app, _) = App::boot(Options::default());
    app.open(fixture_path());
    settle(&mut app, |a| a.document().is_some());
    let orig_w = app.tab.viewer.size(0).width;

    // 1. First margin note on an un-widened page widens the page once.
    let _ = app.begin_margin_note_with_auto_expand(
        0,
        vec![(NormPoint::new(0.12, 0.20), NormPoint::new(0.45, 0.23))],
    );
    settle(&mut app, |a| a.jobs.pending_edit.is_none());
    let widened_w = app.tab.viewer.size(0).width;
    assert!(
        widened_w > orig_w + 150.0,
        "first margin note should widen page once: {orig_w} -> {widened_w}"
    );
    let _ = app.update(Message::Annotation(AnnotationMessage::TextEditAction(
        iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('A')),
    )));
    let _ = app.update(Message::Annotation(AnnotationMessage::TextEditSubmit));

    // 2. Adding a second margin note on the same page does NOT widen again.
    let _ = app.begin_margin_note_with_auto_expand(
        0,
        vec![(NormPoint::new(0.12, 0.25), NormPoint::new(0.45, 0.28))],
    );
    assert!(
        app.jobs.pending_edit.is_none(),
        "second note must not trigger another page widen"
    );
    assert!((app.tab.viewer.size(0).width - widened_w).abs() < 0.5);
    let _ = app.update(Message::Annotation(AnnotationMessage::TextEditAction(
        iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('B')),
    )));
    let _ = app.update(Message::Annotation(AnnotationMessage::TextEditSubmit));
    let (_, second_id) = app.tab.annotation.selected().unwrap();

    // 3. Moving the second margin note card past the right edge of the page widens on demand.
    let view = app.annotation_page_view(0).unwrap();
    let paper = view.paper_frame();
    let card_center = view.paper_vis_to_screen(
        app.tab
            .annotation
            .selected_annotation()
            .unwrap()
            .visual_bounds(paper, paper.page_points)
            .center(),
    );
    let _ = app.update(Message::Annotation(AnnotationMessage::ToggleMode));
    let _ = app.update(Message::Viewer(Interaction::Pressed {
        at: card_center,
        granularity: engine::Granularity::Char,
        extend: false,
    }));
    let _ = app.update(Message::Viewer(Interaction::Dragged {
        at: Point::new(card_center.x + 260.0, card_center.y),
    }));
    let _ = app.update(Message::Viewer(Interaction::Released));
    settle(&mut app, |a| a.jobs.pending_edit.is_none());
    let final_w = app.tab.viewer.size(0).width;
    assert!(
        final_w > widened_w + 100.0,
        "dragging margin note past page edge must widen on demand: {widened_w} -> {final_w} (note {second_id:?})"
    );
}

#[test]
fn selection_and_multiline_highlight_rects_never_vertically_overlap() {
    use crate::annotation::geometry::{NormPoint, PaperFrame};
    use crate::engine::text::{Glyph, PageText, Rect};

    // Simulate tight academic paper lines whose PDFium `loose_bounds` overlap by 2.5pt.
    let glyphs = vec![
        Glyph {
            ch: 'A',
            rect: Rect {
                x0: 40.0,
                y0: 100.0,
                x1: 120.0,
                y1: 115.5,
            },
            size: 11.0,
            style: 0,
        },
        Glyph {
            ch: '\n',
            rect: Rect::default(),
            size: 0.0,
            style: 0,
        },
        Glyph {
            ch: 'B',
            rect: Rect {
                x0: 40.0,
                y0: 113.0,
                x1: 120.0,
                y1: 128.5,
            },
            size: 11.0,
            style: 0,
        },
    ];
    let page_text = PageText::new(glyphs);
    let sel_rects = page_text.rects(0..3);
    assert_eq!(sel_rects.len(), 2);
    assert!(
        sel_rects[0].y1 < sel_rects[1].y0,
        "adjacent selection rows must not vertically overlap: row0={:?}, row1={:?}",
        sel_rects[0],
        sel_rects[1]
    );

    // Multi-line highlight quads with overlapping raw bounds must also de-overlap cleanly.
    let tf = PaperFrame::identity(
        Rectangle::new(Point::ORIGIN, Size::new(600.0, 800.0)),
        Size::new(600.0, 800.0),
    );
    let quads = vec![
        (NormPoint::new(0.10, 0.200), NormPoint::new(0.60, 0.220)),
        (NormPoint::new(0.10, 0.217), NormPoint::new(0.60, 0.237)),
    ];
    let screen = crate::annotation::paths::highlight_quads_screen(&quads, tf, 1.0);
    assert_eq!(screen.len(), 2);
    let r0_bot = screen[0].0.y + screen[0].0.height;
    let r1_top = screen[1].0.y;
    assert!(
        r0_bot < r1_top,
        "adjacent highlight rows must leave a crisp gap without stacking: r0_bot={r0_bot}, r1_top={r1_top}"
    );
}

#[test]
fn margin_note_never_auto_widens_when_right_elements_exist_or_setting_disabled() {
    use crate::annotation::geometry::NormPoint;
    use crate::annotation::model::{Annotation, AnnotationId, AnnotationStyle, Shape};
    use crate::preferences::MarginNoteExpandMode;

    // Case 1: Existing right-side shape blocks auto-widen; note stays on right allowing overlap.
    let (mut app, _) = App::boot(Options::default());
    app.open(fixture_path());
    settle(&mut app, |a| a.document().is_some());
    let orig_w = app.tab.viewer.size(0).width;

    // Place a rectangle on the right half of page 0.
    let mut loaded = crate::annotation::pdf_sync::LoadedDocumentAnnotations::empty();
    loaded.pages.insert(
        0,
        vec![Annotation {
            id: AnnotationId(1),
            shape: Shape::Rect {
                a: NormPoint::new(0.74, 0.18),
                b: NormPoint::new(0.95, 0.34),
            },
            style: AnnotationStyle::default_shape(),
            rotation: 0.0,
        }],
    );
    app.tab.annotation.load_document_annotations(loaded);

    let _ = app.begin_margin_note_with_auto_expand(
        0,
        vec![(NormPoint::new(0.12, 0.20), NormPoint::new(0.45, 0.23))],
    );
    assert!(
        app.jobs.pending_edit.is_none(),
        "must not auto-widen when right-side element already exists"
    );
    assert!((app.tab.viewer.size(0).width - orig_w).abs() < 0.5);
    assert!(app.tab.annotation.is_text_editing());

    // Case 2: Setting `MarginNoteExpandMode::NeverAuto` suppresses initial auto-widen even on pristine page.
    let (mut app2, _) = App::boot(Options::default());
    app2.open(fixture_path());
    settle(&mut app2, |a| a.document().is_some());
    let orig_w2 = app2.tab.viewer.size(0).width;
    let _ = app2.update(Message::SetMarginNoteExpandMode(
        MarginNoteExpandMode::NeverAuto,
    ));
    assert_eq!(
        app2.hidden.margin_note_expand_mode,
        MarginNoteExpandMode::NeverAuto
    );
    let _ = app2.begin_margin_note_with_auto_expand(
        0,
        vec![(NormPoint::new(0.12, 0.20), NormPoint::new(0.45, 0.23))],
    );
    assert!(
        app2.jobs.pending_edit.is_none(),
        "NeverAuto setting must not widen page when adding a margin note"
    );
    assert!((app2.tab.viewer.size(0).width - orig_w2).abs() < 0.5);
    assert!(app2.tab.annotation.is_text_editing());
}

#[test]
fn markdown_and_latex_rasterize_across_text_margin_note_and_bubble() {
    use crate::annotation::geometry::NormPoint;
    use crate::annotation::model::{
        AnchorSide, Annotation, AnnotationId, AnnotationStyle, Shape, TextKind,
    };
    use std::collections::HashMap;

    let rich_text = "# 定理\n**能量**公式：$E = \\frac{1}{2}mv^2 + \\sqrt{a^2 + b^2}$";
    let rich_bubble = "[公式] 满足 **$\\sum_{i=1}^{n} x_i \\le 1$** [[重点]]";

    let anns = vec![
        Annotation {
            id: AnnotationId(10),
            shape: Shape::Text {
                anchor: NormPoint::new(0.10, 0.15),
                kind: TextKind::Area {
                    end: NormPoint::new(0.65, 0.35),
                },
                content: rich_text.to_string(),
            },
            style: AnnotationStyle::default_text(),
            rotation: 0.0,
        },
        Annotation {
            id: AnnotationId(11),
            shape: Shape::MarginNote {
                quads: vec![(NormPoint::new(0.12, 0.40), NormPoint::new(0.45, 0.43))],
                box_a: NormPoint::new(0.70, 0.40),
                box_b: NormPoint::new(0.96, 0.56),
                content: rich_text.to_string(),
                control_points: Vec::new(),
                highlight_side: AnchorSide::Auto,
                box_side: AnchorSide::Auto,
            },
            style: AnnotationStyle::default_margin_note(),
            rotation: 0.0,
        },
        Annotation {
            id: AnnotationId(12),
            shape: Shape::Bubble {
                anchor: NormPoint::new(0.20, 0.65),
                kind: TextKind::Point,
                tail: crate::annotation::bubble::BubbleTail::default(),
                content: rich_bubble.to_string(),
            },
            style: AnnotationStyle::default_bubble(),
            rotation: 0.0,
        },
    ];

    let mut pages = HashMap::new();
    pages.insert(0, anns.clone());
    let _snapshot = crate::annotation::rasterize::AnnotationExportSnapshot {
        visible: true,
        pages,
        page_margin_splits: HashMap::new(),
    };

    let mut rgb = image::RgbImage::from_pixel(600, 800, image::Rgb([255, 255, 255]));
    crate::annotation::rasterize::composite_annotations_onto_rgb(
        &mut rgb,
        &anns,
        Size::new(600.0, 800.0),
    );
    assert!(
        rgb.pixels()
            .any(|p| p.0[0] < 245 || p.0[1] < 245 || p.0[2] < 245),
        "rasterizing Markdown + LaTeX annotations must paint visible pixels"
    );
}

#[test]
fn latex_raw_source_edit_measurement_and_ppt_style_text_box_wrap_height_linkage() {
    use crate::annotation::geometry::{NormPoint, PaperFrame, VisPoint};
    use crate::annotation::interaction::{SelectionHandle, hit_selection_handle};
    use crate::annotation::model::{
        Annotation, AnnotationId, AnnotationStyle, FontChoice, Shape, TextKind,
        measure_plain_text_px_with_font, measure_text_px_with_font,
    };

    // 1. Raw source width of `$\sqrt{2} $` must exceed its folded rich-text render width
    //    so double-clicking into edit mode never clips raw LaTeX/Markdown source.
    let latex = "$\\sqrt{2} $";
    let raw_sz =
        measure_plain_text_px_with_font(latex, 18.0, f32::INFINITY, 1.5, 1.5, FontChoice::DEFAULT);
    let rich_sz =
        measure_text_px_with_font(latex, 18.0, f32::INFINITY, 1.5, 1.5, FontChoice::DEFAULT);
    assert!(
        raw_sz.width > rich_sz.width * 1.4,
        "raw source width ({}) must be much wider than folded rich width ({})",
        raw_sz.width,
        rich_sz.width
    );

    // 2. Point text exposes all 8 surrounding resize handles even in normal Select mode.
    let tf = PaperFrame::identity(
        Rectangle::new(Point::ORIGIN, Size::new(600.0, 800.0)),
        Size::new(600.0, 800.0),
    );
    let point_ann = Annotation {
        id: AnnotationId(301),
        shape: Shape::Text {
            anchor: NormPoint::new(0.15, 0.20),
            kind: TextKind::Point,
            content: latex.to_string(),
        },
        style: AnnotationStyle::default_text(),
        rotation: 0.0,
    };
    let pb = point_ann.visual_bounds(tf, tf.page_points);
    let right_mid = VisPoint::new(pb.x1, pb.center().y);
    assert!(
        matches!(
            hit_selection_handle(&point_ann, right_mid, tf, tf.page_points, false),
            Some(SelectionHandle::Box(_))
        ),
        "clicked Point text must expose surrounding 8 handles in normal Select mode"
    );

    // 3. Area text box height automatically expands for wrapped lines and contracts when widened (PPT-style).
    let long_paragraph = "这是一段用于测试自动换行与文本框宽高联动效果的长段落文字，当文本框较窄时会自动折成多行并撑高框体，拉宽文本框后行数减少高度随之联动收拢。";
    let narrow_ann = Annotation {
        id: AnnotationId(302),
        shape: Shape::Text {
            anchor: NormPoint::new(0.10, 0.20),
            kind: TextKind::Area {
                end: NormPoint::new(0.32, 0.24),
            },
            content: long_paragraph.to_string(),
        },
        style: AnnotationStyle::default_text(),
        rotation: 0.0,
    };
    let wide_ann = Annotation {
        id: AnnotationId(303),
        shape: Shape::Text {
            anchor: NormPoint::new(0.10, 0.20),
            kind: TextKind::Area {
                end: NormPoint::new(0.85, 0.24),
            },
            content: long_paragraph.to_string(),
        },
        style: AnnotationStyle::default_text(),
        rotation: 0.0,
    };
    let narrow_b = narrow_ann.visual_bounds(tf, tf.page_points);
    let wide_b = wide_ann.visual_bounds(tf, tf.page_points);
    assert!(
        narrow_b.height() > 0.06,
        "narrow area text box must auto-grow height to fit wrapped lines: {:?}",
        narrow_b
    );
    assert!(
        narrow_b.height() > wide_b.height() * 1.4,
        "widening area text box must reflow into fewer lines and reduce linked height: narrow={} vs wide={}",
        narrow_b.height(),
        wide_b.height()
    );
}

#[test]
fn sticky_note_internal_link_context_menu_and_unlock_dialog_workflow() {
    use crate::annotation::geometry::NormPoint;
    use crate::annotation::model::Shape;
    use crate::ui::context_menu::{Action, ContextMenu};

    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |a| {
        a.tab.opening.is_none() && a.document().is_some() && a.tab.viewer.is_complete()
    });
    let size = Size::new(1180.0, 820.0);
    let _ = app.update(Message::WindowSize(size));
    let _ = app.update(Message::Viewer(Interaction::Resized(
        app.page_view_size_at(size),
    )));

    // 1. Text selection context menu removes web search and exposes Sticky Note + Internal Link.
    let source0 = app.tab.viewer_order.source_at(0);
    let sample_quads = vec![(NormPoint::new(0.15, 0.22), NormPoint::new(0.45, 0.25))];
    app.context_menu = Some(ContextMenu::TextSelection {
        window_at: Point::new(240.0, 260.0),
        selected_text: "测试文本".to_string(),
        pages: vec![(source0, sample_quads.clone())],
        anchor_slot: 0,
        anchor_top_pt: Some(120.0),
        has_overlapping_markup: false,
        has_overlapping_text_color: false,
    });
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        assert!(ui.find("添加附注").is_ok());
        assert!(ui.find("文字颜色").is_ok());
        assert!(ui.find("添加链接跳转…").is_ok());
        assert!(ui.find("网页搜索").is_err(), "web search must be removed");
    }

    // 2. Adding a Sticky Note does NOT widen the page and commits cleanly via TextEditSubmit.
    let orig_crop = app.tab.edits.current().crop_of(source0);
    let _ = app.update(Message::ContextMenuAction(Action::AddStickyNote));
    assert!(app.tab.annotation.is_text_editing());
    assert_eq!(app.tab.edits.current().crop_of(source0), orig_crop);
    let _ = app.update(Message::Annotation(AnnotationMessage::TextEditAction(
        iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('注')),
    )));
    let _ = app.update(Message::Annotation(AnnotationMessage::TextEditSubmit));
    assert!(!app.tab.annotation.is_text_editing());
    let anns = app.tab.annotation.page_annotations(source0).unwrap();
    assert!(matches!(anns[0].shape, Shape::StickyNote { .. }));
    assert!(app.tab.annotation.has_hover_targets());

    // 3. Adding an Internal Link enters target-picking mode, binds target on click, and returns to source scroll.
    let return_y = app.tab.viewer.scroll_y();
    app.context_menu = Some(ContextMenu::TextSelection {
        window_at: Point::new(240.0, 260.0),
        selected_text: "链接来源".to_string(),
        pages: vec![(source0, sample_quads.clone())],
        anchor_slot: 0,
        anchor_top_pt: Some(120.0),
        has_overlapping_markup: false,
        has_overlapping_text_color: false,
    });
    let _ = app.update(Message::ContextMenuAction(Action::AddInternalLink));
    assert!(app.pending_link_pick.is_some());

    // Navigate to page 2 (slot 1) and click inside it to pick the link target.
    app.tab.viewer.go_to_page(1);
    let (p1_rect, _) = app.tab.viewer.page_geometry(1).expect("page 1 visible");
    let target_click = Point::new(
        p1_rect.x + p1_rect.width * 0.4,
        p1_rect.y + p1_rect.height * 0.35,
    );
    let _ = app.update(Message::Viewer(Interaction::Pressed {
        at: target_click,
        granularity: crate::engine::Granularity::Char,
        extend: false,
    }));
    let _ = app.update(Message::Viewer(Interaction::Released));
    let _ = app.update(Message::Viewer(Interaction::Clicked { at: target_click }));
    assert!(app.pending_link_pick.is_none());
    assert!(
        (app.tab.viewer.scroll_y() - return_y).abs() < 2.0,
        "after picking link target, viewer must return to source scroll position"
    );

    let link_ann = app
        .tab
        .annotation
        .page_annotations(source0)
        .unwrap()
        .iter()
        .find(|a| matches!(a.shape, Shape::InternalLink { .. }))
        .expect("internal link added");
    assert_eq!(link_ann.style.color, [0.0, 0.0, 1.0, 1.0]);
    if let Shape::InternalLink { target_source, .. } = link_ann.shape {
        assert_eq!(target_source, app.tab.viewer_order.source_at(1));
    }

    // 4. About dialog exposes v1.0.0, MIT License notice, project home, and update check.
    let _ = app.update(Message::ShowAbout);
    app.dialog_motion = crate::motion::Tween::new(1.0);
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        assert!(ui.find("开源许可（MIT License）").is_ok());
        assert!(ui.find("项目主页 ↗").is_ok());
        assert!(ui.find("发布与更新 ↗").is_ok());
    }
    let _ = app.update(Message::ToggleAboutLicense);
    assert!(app.about_license_expanded);

    // 5. Unlock PDF dialog opens from File menu pre-filled with the current PDF path.
    let _ = app.update(Message::ShowUnlockDialog);
    let dlg = app.dialog.as_ref().expect("unlock dialog open");
    assert_eq!(dlg.kind, ui::dialog::Kind::UnlockPdf);
    assert!(dlg.unlock_input.is_some());
    assert!(dlg.unlock_remove_encryption);
    assert!(dlg.unlock_remove_signatures);
    assert!(!dlg.unlock_remove_sig_appearances);
}

#[test]
fn nav_capsule_always_visible_scroll_mode_switch_and_outline_expand_collapse() {
    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let size = Size::new(1360.0, 870.0);
    app.window_size = size;
    app.tab.viewer.set_viewport(app.page_view_size_at(size));

    // 1. Bottom-right navigation capsule is mounted even when history is empty,
    // and clicking its disabled buttons does not leak into the viewer.
    assert!(!app.can_navigate_back());
    assert!(!app.can_navigate_forward());
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        let edge = theme::edge_for(app.chrome_style, size.width);
        let capsule_x = size.width - edge - 20.0;
        let back_y = size.height - edge - 74.0 + 6.0 + 15.0;
        ui.point_at(Point::new(capsule_x, back_y));
        ui.simulate([
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)),
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                iced::mouse::Button::Left,
            )),
        ]);
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(
            messages.iter().any(|m| matches!(m, Message::DialogIgnore)),
            "bottom-right navigation capsule must be mounted and swallow clicks even with empty history"
        );
        assert!(
            !messages.iter().any(|m| matches!(m, Message::Viewer(_))),
            "clicks on disabled navigation capsule should not leak to viewer"
        );
    }

    // 2. ScrollMode defaults to Smooth; switching to Direct disables wheel & jump inertia.
    assert_eq!(
        app.hidden.scroll_mode,
        crate::preferences::ScrollMode::Smooth
    );
    assert!(app.tab.viewer.smooth_scroll());
    app.tab.viewer.go_to_page(0);
    app.tab.viewer.wheel_by(0.0, 120.0);
    assert!(
        app.tab.viewer.scrolling(),
        "Smooth mode must animate wheel scroll with spring inertia"
    );

    let _ = app.update(Message::ShowSettings);
    app.dialog_motion = crate::motion::Tween::new(1.0);
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        assert!(ui.find("页面滑动效果").is_ok());
        assert!(ui.find("缓动平滑").is_ok());
        assert!(ui.find("常规直接").is_ok());
    }
    let _ = app.update(Message::DialogClose);
    app.dialog = None;
    app.dialog_motion = crate::motion::Tween::new(0.0);

    let _ = app.update(Message::SetScrollMode(
        crate::preferences::ScrollMode::Direct,
    ));
    assert_eq!(
        app.hidden.scroll_mode,
        crate::preferences::ScrollMode::Direct
    );
    assert!(!app.tab.viewer.smooth_scroll());
    assert!(!app.tab.viewer.scrolling());

    let y_before = app.tab.viewer.scroll_y();
    app.tab.viewer.wheel_by(0.0, 120.0);
    assert!(
        !app.tab.viewer.scrolling(),
        "Direct mode must scroll immediately without inertia animation"
    );
    assert!(
        (app.tab.viewer.scroll_y() - (y_before + 120.0)).abs() < 1.0,
        "Direct mode wheel scroll should apply exact delta immediately"
    );

    // Jumping in Direct mode lands immediately without smooth page scroll animation.
    app.jump(navigation::Destination::LoadedSlot { page: 1, top: None });
    assert!(!app.tab.viewer.scrolling());
    assert_eq!(app.current_page(), 1);
    assert!(app.can_navigate_back());

    // 3. Outline tab merges Expand/Collapse into one toggle button that swaps label on click.
    let outline = vec![
        crate::engine::OutlineItem {
            title: "Chapter 1".into(),
            depth: 0,
            page: Some(0),
            top: None,
        },
        crate::engine::OutlineItem {
            title: "Section 1.1".into(),
            depth: 1,
            page: Some(0),
            top: Some(100.0),
        },
        crate::engine::OutlineItem {
            title: "Chapter 2".into(),
            depth: 0,
            page: Some(1),
            top: None,
        },
    ];
    app.apply_outline_update(outline);
    app.sidebar.open = true;
    app.motion.set_sidebar(true);
    app.motion.sidebar.value = 1.0;
    let _ = app.update(Message::ShowTab(sidebar::Tab::Outline));

    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        assert!(ui.find("收起书签").is_ok());
        assert!(ui.find("展开书签").is_err());
        assert!(ui.find("Section 1.1").is_ok());
    }

    let _ = app.update(Message::CollapseAllOutline);
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        assert!(ui.find("展开书签").is_ok());
        assert!(ui.find("收起书签").is_err());
        assert!(ui.find("Chapter 1").is_ok());
        assert!(ui.find("Section 1.1").is_err());
    }

    let _ = app.update(Message::ExpandAllOutline);
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        assert!(ui.find("收起书签").is_ok());
        assert!(ui.find("展开书签").is_err());
        assert!(ui.find("Section 1.1").is_ok());
    }

    // 4. Outline virtualized rows cover both target offset and lagging scrollable offset
    // so rapid wheel scrolling never flashes blank rows at the top.
    app.sidebar.height = 300.0;
    app.sidebar.outline_viewport_offset = 0.0;
    app.sidebar.offset = 560.0;
    let range = app.sidebar.visible_rows(80);
    assert_eq!(
        range.start, 0,
        "top rows must remain mounted while scrollable catches up"
    );
    assert!(range.end >= 30, "target rows must also be mounted");

    // 5. Right-clicking the top document filename opens the context menu with "打开文件位置".
    let expected_path = app.document().unwrap().path.clone();
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        // Top-left filename inside the Windows file capsule sits right of the Open button.
        let expected_label = format!("● {}", expected_path.file_name().unwrap().to_string_lossy());
        let found = ui
            .find(expected_label.as_str())
            .expect("top filename visible");
        let title_pt = found
            .visible_bounds()
            .expect("top filename bounds")
            .center();
        ui.point_at(title_pt);
        ui.simulate([
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
                iced::mouse::Button::Right,
            )),
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                iced::mouse::Button::Right,
            )),
        ]);
        let messages: Vec<_> = ui.into_messages().collect();
        let right_click = messages.iter().find_map(|m| match m {
            Message::TitleRightClicked {
                path,
                tab_index,
                window_at,
            } => Some((path.clone(), *tab_index, *window_at)),
            _ => None,
        });
        let (clicked_path, tab_index, window_at) = right_click.unwrap_or_else(|| {
            panic!("right-clicking top filename at {title_pt:?} must emit TitleRightClicked; got {messages:?}")
        });
        assert_eq!(clicked_path.as_ref(), Some(&expected_path));
        assert_eq!(tab_index, None);
        let _ = app.update(Message::TitleRightClicked {
            path: clicked_path,
            tab_index,
            window_at,
        });
    }
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        assert!(ui.find("关闭文件").is_ok(), "Close File menu item visible");
        ui.click("打开文件位置")
            .expect("Open File Location menu item");
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(messages.iter().any(|m| matches!(
            m,
            Message::ContextMenuAction(ui::context_menu::Action::OpenFileLocation(p))
                if p == &expected_path
        )));
    }
    app.context_menu = None;

    // 6. Right-clicking a tab label in multi-tab mode emits TitleRightClicked with tab_index,
    //    and clicking "关闭文件" closes that specific tab.
    let second_path = expected_path.with_file_name("second-doc.pdf");
    let mut second_slot = tabs::TabSlot::demo("second-doc.pdf", false);
    second_slot.path = Some(second_path.clone());
    app.tab_slots.push(second_slot);
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        let found = ui.find("second-doc.pdf").expect("second tab visible");
        let tab_pt = found.visible_bounds().expect("second tab bounds").center();
        ui.point_at(tab_pt);
        ui.simulate([
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
                iced::mouse::Button::Right,
            )),
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                iced::mouse::Button::Right,
            )),
        ]);
        let messages: Vec<_> = ui.into_messages().collect();
        let right_click = messages.iter().find_map(|m| match m {
            Message::TitleRightClicked {
                path,
                tab_index,
                window_at,
            } => Some((path.clone(), *tab_index, *window_at)),
            _ => None,
        });
        let (path, tab_index, window_at) = right_click.unwrap_or_else(|| {
            panic!("right-clicking second tab must emit TitleRightClicked; got {messages:?}")
        });
        assert_eq!(path.as_ref(), Some(&second_path));
        assert_eq!(tab_index, Some(1));
        let _ = app.update(Message::TitleRightClicked {
            path,
            tab_index,
            window_at,
        });
    }
    let _ = app.update(Message::ContextMenuAction(
        ui::context_menu::Action::CloseFile(Some(1)),
    ));
    assert!(
        app.tab_slots.get(1).is_none_or(|s| s.closing),
        "CloseFile(Some(1)) must close the right-clicked tab"
    );
    app.tab_slots.truncate(1);
    app.context_menu = None;

    // 7. Right-clicking an item in the multi-PDF overflow dropdown list emits the same TitleRightClicked.
    app.hidden.tab_bar_mode = crate::preferences::TabBarMode::DropdownLimit;
    for idx in 1..=6 {
        let mut slot = tabs::TabSlot::demo(format!("extra-{idx}.pdf"), false);
        slot.path = Some(expected_path.with_file_name(format!("extra-{idx}.pdf")));
        app.tab_slots.push(slot);
    }
    app.tab_overflow_hovered = true;
    app.tab_overflow_motion = crate::motion::Tween::cubic(1.0);
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        let found = ui
            .find("extra-5.pdf")
            .expect("6th tab visible inside overflow dropdown");
        let item_pt = found
            .visible_bounds()
            .expect("overflow item bounds")
            .center();
        ui.point_at(item_pt);
        ui.simulate([
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
                iced::mouse::Button::Right,
            )),
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                iced::mouse::Button::Right,
            )),
        ]);
        let messages: Vec<_> = ui.into_messages().collect();
        let expected_overflow_path = expected_path.with_file_name("extra-5.pdf");
        let right_click = messages.iter().find_map(|m| match m {
            Message::TitleRightClicked {
                path,
                tab_index,
                window_at,
            } => Some((path.clone(), *tab_index, *window_at)),
            _ => None,
        });
        let (path, tab_index, window_at) = right_click.unwrap_or_else(|| {
            panic!(
                "right-clicking overflow list item must emit TitleRightClicked; got {messages:?}"
            )
        });
        assert_eq!(path.as_ref(), Some(&expected_overflow_path));
        assert_eq!(tab_index, Some(5));
        let _ = app.update(Message::TitleRightClicked {
            path,
            tab_index,
            window_at,
        });
    }
    // Opening the context menu over the overflow dropdown must keep the dropdown visible,
    // even after the menu backdrop fires TabOverflowHover(false) and >140ms elapses.
    assert!(
        app.tab_overflow_motion.value > 0.99 && app.tab_overflow_motion.to > 0.99,
        "overflow dropdown must stay open immediately after right-click"
    );
    let _ = app.update(Message::TabOverflowHover(false));
    assert!(
        app.tab_overflow_close_at.is_none(),
        "hover-leave while DocumentTitle context menu is open must not schedule dropdown close"
    );
    let _ = app.update(Message::Animate(
        Instant::now() + std::time::Duration::from_millis(300),
    ));
    assert!(
        app.tab_overflow_motion.value > 0.99,
        "overflow dropdown must remain visible while context menu is open"
    );
    // Dismissing the context menu while pointer is outside resumes normal 140ms auto-close.
    let _ = app.update(Message::ContextMenuAction(ui::context_menu::Action::Close));
    assert!(app.tab_overflow_close_at.is_some());
    app.tab_slots.truncate(1);
    app.tab_overflow_hovered = false;
    app.tab_overflow_close_at = None;
    app.tab_overflow_motion = crate::motion::Tween::cubic(0.0);

    // 8. Default text colors can be customized and reset in Settings, mutually exclusive with highlight editor.
    let _ = app.update(Message::ShowSettings);
    app.dialog_motion = crate::motion::Tween::new(1.0);
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: ui::font(),
                ..iced::Settings::default()
            },
            size,
            app.view(),
        );
        assert!(ui.find("默认高亮颜色").is_ok());
        assert!(ui.find("默认文字颜色").is_ok());
    }
    let _ = app.update(Message::SelectHighlightPresetSlot(0));
    assert_eq!(app.highlight_editor_slot, Some(0));
    let _ = app.update(Message::SelectTextColorPresetSlot(2));
    assert_eq!(app.highlight_editor_slot, None);
    assert_eq!(app.text_color_editor_slot, Some(2));
    let _ = app.update(Message::TextColorPresetHexInput {
        index: 2,
        hex: "#123456".into(),
    });
    assert_eq!(
        crate::annotation::color::rgba_to_hex(app.text_colors[2]),
        "#123456"
    );
    let _ = app.update(Message::ResetTextColorPresetColors);
    assert_eq!(app.text_colors, crate::preferences::DEFAULT_TEXT_COLORS);
}

#[test]
fn selected_text_color_replaces_clears_and_rasterizes() {
    use crate::annotation::geometry::NormPoint;
    use crate::annotation::model::{
        Annotation, AnnotationId, AnnotationStyle, Shape, TextMarkupKind,
    };
    use crate::annotation::rasterize::composite_annotations_onto_rgb;
    use crate::ui::context_menu::{Action, ContextMenu, TEXT_COLOR_SWATCHES};

    let (mut app, _) = App::boot(Options {
        file: Some(fixture_path()),
        ..Options::default()
    });
    settle(&mut app, |app| app.document().is_some());
    let source0 = app.tab.viewer_order.source_at(0);
    let quads = vec![(NormPoint::new(0.10, 0.20), NormPoint::new(0.50, 0.26))];
    let pages = vec![(source0, quads.clone())];
    let red = TEXT_COLOR_SWATCHES[0].0;
    let blue = TEXT_COLOR_SWATCHES[1].0;
    let yellow = app.highlight_colors[0];

    let open_menu = |app: &mut App| {
        let has_hl = app.tab.annotation.has_overlapping_text_markup(&pages);
        let has_tc = app.tab.annotation.has_overlapping_text_color(&pages);
        app.context_menu = Some(ContextMenu::TextSelection {
            window_at: Point::new(200.0, 220.0),
            selected_text: "重点文字".into(),
            pages: pages.clone(),
            anchor_slot: 0,
            anchor_top_pt: Some(120.0),
            has_overlapping_markup: has_hl,
            has_overlapping_text_color: has_tc,
        });
    };

    // 1. Add both a yellow highlight and red text color on the same selection.
    open_menu(&mut app);
    let _ = app.update(Message::ContextMenuAction(Action::Highlight(yellow)));
    open_menu(&mut app);
    let _ = app.update(Message::ContextMenuAction(Action::TextColor(red)));
    assert!(app.tab.annotation.has_overlapping_text_markup(&pages));
    assert!(app.tab.annotation.has_overlapping_text_color(&pages));

    // 2. Re-coloring to blue replaces red without stacking two TextColor annotations
    //    and leaves the yellow highlight untouched; one Undo restores red cleanly.
    open_menu(&mut app);
    let _ = app.update(Message::ContextMenuAction(Action::TextColor(blue)));
    let list = app.tab.annotation.page_annotations(source0).unwrap();
    let text_colors: Vec<_> = list
        .iter()
        .filter(|a| {
            matches!(
                a.shape,
                Shape::Highlight {
                    kind: TextMarkupKind::TextColor,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(
        text_colors.len(),
        1,
        "new TextColor must replace old overlapping one"
    );
    assert_eq!(text_colors[0].style.color, blue);
    assert_eq!(
        list.len(),
        2,
        "yellow highlight must coexist with TextColor"
    );

    let _ = app.update(Message::Undo);
    let restored = app
        .tab
        .annotation
        .page_annotations(source0)
        .unwrap()
        .iter()
        .find(|a| {
            matches!(
                a.shape,
                Shape::Highlight {
                    kind: TextMarkupKind::TextColor,
                    ..
                }
            )
        })
        .expect("undo restores red TextColor");
    assert_eq!(restored.style.color, red);

    // 3. Clearing highlight leaves TextColor intact, and clearing TextColor restores default.
    open_menu(&mut app);
    let _ = app.update(Message::ContextMenuAction(Action::ClearHighlight));
    assert!(!app.tab.annotation.has_overlapping_text_markup(&pages));
    assert!(app.tab.annotation.has_overlapping_text_color(&pages));

    open_menu(&mut app);
    let _ = app.update(Message::ContextMenuAction(Action::ClearTextColor));
    assert!(!app.tab.annotation.has_overlapping_text_color(&pages));

    // 4. Screen blending in rasterizer keeps white paper untouched and turns black glyphs red.
    let mut rgb = image::RgbImage::from_pixel(100, 100, image::Rgb([255, 255, 255]));
    // Draw a black glyph pixel inside the quad [10..50, 20..26].
    rgb.put_pixel(25, 23, image::Rgb([0, 0, 0]));
    let tc_ann = Annotation {
        id: AnnotationId(77),
        shape: Shape::Highlight {
            quads: quads.clone(),
            kind: TextMarkupKind::TextColor,
        },
        style: AnnotationStyle {
            color: red,
            opacity: 1.0,
            ..AnnotationStyle::default_highlight()
        },
        rotation: 0.0,
    };
    composite_annotations_onto_rgb(
        &mut rgb,
        std::slice::from_ref(&tc_ann),
        Size::new(100.0, 100.0),
    );
    assert_eq!(
        *rgb.get_pixel(20, 23),
        image::Rgb([255, 255, 255]),
        "white paper inside TextColor quad must stay pure white"
    );
    let dyed = *rgb.get_pixel(25, 23);
    assert!(
        dyed[0] > 200 && dyed[1] < 60 && dyed[2] < 50,
        "black glyph inside TextColor quad must turn crimson red, got {dyed:?}"
    );
}
