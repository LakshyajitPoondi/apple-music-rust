use super::super::preview_tests::{preview_app, save_preview, services};
use super::*;
use crate::auto_eq::tests::{downloaded, failed, finish, ready, tell};
use am_config::OutputMode;
use rust_glass::input::Event;
use rust_glass::App as _;
use tokio::sync::mpsc::UnboundedReceiver;

/// The row and the window, without a graphics card.
struct Page {
    ctx: Context,
    app: GlassApp,
    sent: UnboundedReceiver<Message>,
    size: Vec2,
    /// The whole page of the settings is under it, and not only the row.
    whole: bool,
    /// What the window answered about the shortcuts.
    busy: bool,
}

impl Page {
    async fn new(size: Vec2) -> Self {
        crate::lang::tests::only_here("en-GB");
        let mut app = preview_app(services().await);
        let (input, sent) = tokio::sync::mpsc::unbounded_channel();
        app.input = input;
        app.app.lock().services.config.lock().audio = AudioConfig::default();
        let mut ctx = Context::new();
        ctx.set_accessibility(true);
        ctx.theme.reduce_motion = true;
        let mut page = Self {
            ctx,
            app,
            sent,
            size,
            whole: false,
            busy: false,
        };
        page.settle();
        page
    }

    fn audio(&self) -> AudioConfig {
        self.app.app.lock().config().audio
    }

    fn frame(&mut self, events: &[Event]) {
        let time = self.ctx.time + 0.05;
        self.ctx.begin_frame(self.size, 1.0, time, events);
        let shared = self.app.app.clone();
        {
            let state = shared.lock();
            let app = &mut self.app;
            app.text_editing = false;
            let area = rect(10.0, 10.0, self.size.x - 20.0, self.size.y - 20.0);
            let whole = self.whole;
            region(&mut self.ctx, "row", area, |ui| {
                if whole {
                    app.settings_page(ui, &state, 0.0);
                } else {
                    app.auto_eq_row(ui, &state.config().audio);
                }
            });
            self.busy = app.draw_auto_eq(&mut self.ctx, &state);
        }
        self.ctx.end_frame();
        while let Ok(message) = self.sent.try_recv() {
            // What it would begin is not done: nothing is downloaded.
            drop(shared.lock().dispatch(message));
        }
    }

    fn settle(&mut self) {
        for _ in 0..12 {
            self.frame(&[]);
        }
    }

    fn shows(&self, label: &str) -> bool {
        let mut nodes = self.ctx.access_nodes().iter();
        nodes.any(|node| node.label == label && !node.disabled)
    }

    fn click(&mut self, label: &str) {
        let nodes = self.ctx.access_nodes().iter().rev();
        let mut known = nodes.filter(|node| node.label == label && !node.disabled);
        let Some(at) = known.next().map(|node| node.rect.center()) else {
            let all = self.ctx.access_nodes().iter();
            let all: Vec<_> = all.map(|node| (&node.label, node.disabled)).collect();
            panic!("no {label} in {all:?}");
        };
        self.frame(&[Event::PointerMoved(at)]);
        self.frame(&[Event::PointerDown]);
        self.frame(&[Event::PointerUp]);
        self.settle();
    }

    fn write(&mut self, text: &str) {
        self.frame(&[Event::Text(text.into())]);
        self.settle();
    }

    fn key(&mut self, key: Key) {
        self.frame(&[Event::Key(key)]);
        self.settle();
    }

    #[allow(clippy::await_holding_lock)]
    async fn calculated(&mut self) {
        let shared = self.app.app.clone();
        let mut app = shared.lock();
        let task = downloaded(&mut app);
        finish(&mut app, task).await;
        drop(app);
        self.settle();
    }

    fn end(self) {
        self.app.app.lock().services.engine.shutdown();
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn headphones_are_found_tuned_and_saved_with_the_keyboard() {
    let mut page = Page::new(vec2(900.0, 900.0)).await;
    assert!(!page.busy && !page.shows("Close"));
    page.click("Set up");
    assert!(page.busy && page.shows("Close"));
    // The search has the keyboard already.
    assert!(page.app.text_editing);
    page.write("sennheiser hd 6");
    let found = list::search("sennheiser hd 6");
    assert!(found.len() > 2);
    let label = |entry: &Entry| format!("{}, Measured by {}", entry.name, entry.reviewer);
    assert!(page.shows(&label(found[0])) && page.shows(&label(found[1])));

    // Escape closes the results first, and Down brings them back.
    page.key(Key::Escape);
    assert!(page.busy && !page.shows(&label(found[0])));
    page.key(Key::Down);
    assert!(page.shows(&label(found[0])));
    page.key(Key::Down);
    page.key(Key::Down);
    page.key(Key::Up);
    page.key(Key::Enter);
    {
        let app = page.app.app.lock();
        let window = app.sound.auto_eq.window.as_ref().expect("the window");
        let chosen = window.headphones.as_ref().expect("headphones");
        assert_eq!(chosen.from, Source::Listed(found[1]));
        assert!(matches!(window.work, Work::Downloading));
    }
    assert!(page.shows("Downloading the measurement…"));
    // The name is selected: typing searches anew.
    page.write("zzz");
    assert!(page.shows("No headphones with this name."));
    page.key(Key::Escape);
    assert!(!page.shows("Create EQ"));
    page.calculated().await;
    assert!(page.shows("Create EQ"));
    let nodes = page.ctx.access_nodes().iter();
    let graph = nodes.filter(|node| node.label.starts_with("Graph: now "));
    assert_eq!(graph.count(), 1);

    page.click("Create EQ");
    assert!(page.shows("Your EQ is on") && !page.shows("Create EQ"));
    assert!(page.shows("Change") && !page.shows("Set up"));
    page.click("Save");
    assert!(!page.busy);
    let audio = page.audio();
    let name = format!("{} – Harman over-ear 2018", found[1].name);
    assert_eq!(audio.filter_presets.len(), 1);
    assert_eq!(audio.filter_presets[0].name, name);

    // The same again: the name is taken.
    page.click("Change");
    page.calculated().await;
    page.click("Create EQ");
    page.click("Save");
    assert!(page.busy && page.shows("Replace"));
    page.click("Cancel");
    assert!(page.busy && page.shows("Your EQ is on"));
    page.click("Save");
    page.click("Replace");
    assert!(!page.busy);
    assert_eq!(page.audio().filter_presets.len(), 1);
    page.end();
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn the_row_tells_whether_the_filters_are_still_these() {
    let mut page = Page::new(vec2(900.0, 900.0)).await;
    let name = "Sennheiser HD 600";
    assert!(page.shows("Set up"));
    {
        let shared = page.app.app.clone();
        let mut app = shared.lock();
        ready(&mut app, name).await;
        drop(tell(&mut app, AutoMsg::Create));
        drop(tell(&mut app, AutoMsg::Close));
    }
    page.settle();
    assert!(page.shows("Change") && !page.shows("Set up"));
    let set = |page: &Page, change: fn(&mut AudioConfig)| {
        change(&mut page.app.app.lock().services.config.lock().audio);
    };
    set(&page, |audio| audio.equalizer_on = false);
    page.settle();
    assert!(page.shows("Set up"));
    set(&page, |audio| audio.equalizer_on = true);
    page.settle();
    assert!(page.shows("Change"));
    set(&page, |audio| audio.equalizer_points[0].gain += 1.0);
    page.settle();
    assert!(page.shows("Set up"));
    page.end();
}

#[tokio::test]
async fn what_hides_the_equalizer_is_told() {
    let mut page = Page::new(vec2(390.0, 500.0)).await;
    let genre = "Equalizer by Genre is on: it replaces this EQ on some songs.";
    let perfect = "Bit-perfect is on: no equalizer is heard.";
    page.click("Set up");
    assert!(!page.shows(genre) && !page.shows(perfect));
    let mode = {
        let app = page.app.app.lock();
        let audio = &mut app.services.config.lock().audio;
        audio.genre_equalizer = true;
        audio.output_mode = OutputMode::Exclusive;
        audio.output_mode
    };
    page.settle();
    assert!(page.shows(genre) && page.shows(perfect));
    page.click("Turn Off");
    assert!(!page.shows(genre) && page.shows(perfect));
    let audio = page.audio();
    assert!(!audio.genre_equalizer && audio.output_mode == mode);
    // With an empty search Escape closes the window.
    page.key(Key::Escape);
    assert!(!page.busy);
    page.click("Set up");
    page.click("Close");
    assert!(!page.busy);
    page.end();
}

/// The search of the settings is under the window, and keeps its text.
#[tokio::test]
async fn the_keys_are_for_the_window_and_not_for_the_page() {
    let mut page = Page::new(vec2(1200.0, 900.0)).await;
    page.whole = true;
    {
        let mut app = page.app.app.lock();
        app.screen = crate::Screen::Settings;
        app.preferences.page = Some(crate::preferences::Page::Effects);
    }
    page.settle();
    let searched = Id::new("preferences-query");
    page.ctx.set(searched, String::from("auto eq"));
    page.settle();
    page.click("Set up");
    page.write("hd 6");
    let held = rust_glass::input::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    page.frame(&[Event::Modifiers(held), Event::Key(Key::Char('f'))]);
    page.frame(&[Event::Modifiers(Default::default())]);
    page.write("00");
    assert_eq!(page.ctx.get::<String>(searched), "auto eq");
    page.key(Key::Escape);
    assert!(page.busy);
    page.key(Key::Escape);
    assert!(!page.busy);
    assert_eq!(page.ctx.get::<String>(searched), "auto eq");
    // Then they are for the page again.
    page.key(Key::Escape);
    assert_eq!(page.ctx.get::<String>(searched), "");
    page.end();
}

/// Pictures of the row and of the window.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
#[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
async fn render_auto_eq() {
    use rust_glass::headless::Headless;
    crate::lang::tests::only_here("en-GB");
    let shared = services().await;
    let sizes = [
        (1280, 900, true, "wide"),
        (1280, 900, false, "light"),
        (390, 844, true, "compact"),
        (390, 560, false, "small"),
    ];
    for (width, height, dark, key) in sizes {
        let mut app = preview_app(shared.clone());
        let (input, mut sent) = tokio::sync::mpsc::unbounded_channel();
        app.input = input;
        {
            let mut state = app.app.lock();
            state.dark = dark;
            state.screen = crate::Screen::Settings;
            state.preferences.page = Some(crate::preferences::Page::Effects);
            state.services.config.lock().audio = AudioConfig::default();
        }
        let mut host = Headless::new(width, height, 1.0).expect("preview renderer");
        host.ctx.set_accessibility(true);
        app.setup(&mut host.ctx);
        let picture = |host: &Headless, name: &str| {
            save_preview(host, width, height, &format!("auto-eq-{key}-{name}"));
        };
        let click = |host: &mut Headless,
                     app: &mut GlassApp,
                     sent: &mut UnboundedReceiver<Message>,
                     label: &str| {
            let nodes = host.ctx.access_nodes().iter().rev();
            let mut known = nodes.filter(|node| node.label == label);
            let at = known.next().expect(label).rect.center();
            for event in [
                Event::PointerMoved(at),
                Event::PointerDown,
                Event::PointerUp,
            ] {
                host.step(app, 1.0 / 60.0, &[event]);
            }
            while let Ok(message) = sent.try_recv() {
                drop(app.app.lock().dispatch(message));
            }
            host.settle(app, 1.0);
        };
        host.settle(&mut app, 1.5);
        picture(&host, "row");
        click(&mut host, &mut app, &mut sent, "Set up");
        picture(&host, "empty");
        host.step(&mut app, 1.0 / 60.0, &[Event::Text("hd 6".into())]);
        host.settle(&mut app, 1.0);
        picture(&host, "results");
        host.step(&mut app, 1.0 / 60.0, &[Event::Text("00".into())]);
        host.settle(&mut app, 0.5);
        host.step(&mut app, 1.0 / 60.0, &[Event::Key(Key::Enter)]);
        while let Ok(message) = sent.try_recv() {
            drop(app.app.lock().dispatch(message));
        }
        host.settle(&mut app, 1.0);
        picture(&host, "working");
        failed(&mut app.app.lock());
        host.settle(&mut app, 1.0);
        picture(&host, "failed");
        click(&mut host, &mut app, &mut sent, "Try Again");
        {
            let shared = app.app.clone();
            let mut state = shared.lock();
            let task = downloaded(&mut state);
            finish(&mut state, task).await;
        }
        host.settle(&mut app, 1.0);
        picture(&host, "graph");
        click(&mut host, &mut app, &mut sent, "Create EQ");
        {
            let state = app.app.lock();
            let audio = &mut state.services.config.lock().audio;
            audio.genre_equalizer = true;
            audio.output_mode = OutputMode::Exclusive;
        }
        host.settle(&mut app, 1.0);
        picture(&host, "created-warnings");
        {
            let state = app.app.lock();
            let audio = &mut state.services.config.lock().audio;
            audio.genre_equalizer = false;
            audio.output_mode = AudioConfig::default().output_mode;
        }
        host.settle(&mut app, 1.0);
        picture(&host, "created");
        click(&mut host, &mut app, &mut sent, "Save");
        picture(&host, "row-after");
    }
    shared.engine.shutdown();
}
