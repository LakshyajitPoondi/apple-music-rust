use super::*;
use crate::glass::preview_tests::services;
use crate::preferences::Page;
use am_core::equalizer::SavedFilters;

const HD600: &[u8] = include_bytes!("../../../am-audio/tests/assets/headphone/hd600.csv");

/// Headphones of the list that were measured over the ears.
pub(crate) fn entry(name: &str) -> &'static Entry {
    let mut entries = list::entries().iter();
    entries.find(|entry| entry.name == name).expect(name)
}

async fn app() -> App {
    crate::lang::tests::only_here("en-GB");
    let (app, _) = App::new(services().await);
    app.services.config.lock().audio = AudioConfig::default();
    app
}

pub(crate) fn tell(app: &mut App, told: AutoMsg) -> Task<Message> {
    app.update_sound(SoundMsg::Auto(told))
}

fn window(app: &App) -> &Window {
    app.sound.auto_eq.window.as_ref().expect("the window")
}

/// The answer of the download, which never begins here.
pub(crate) fn downloaded(app: &mut App) -> Task<Message> {
    assert!(matches!(window(app).work, Work::Downloading));
    let number = app.sound.auto_eq.last;
    let curve = Response::read(HD600).expect("the measurement");
    tell(
        app,
        AutoMsg::Read(number, Slot::Headphones, Ok(Arc::new(curve))),
    )
}

/// The download breaks off.
pub(crate) fn failed(app: &mut App) {
    let number = app.sound.auto_eq.last;
    let failure = Failure::Download(Error::Offline);
    let told = AutoMsg::Read(number, Slot::Headphones, Err(failure));
    drop(tell(app, told));
    assert!(matches!(window(app).work, Work::Failed(_)));
}

/// Does `task`, and all that follows from it.
pub(crate) async fn finish(app: &mut App, task: Task<Message>) {
    let (sender, mut answers) = tokio::sync::mpsc::unbounded_channel();
    task.spawn(sender.clone());
    while matches!(window(app).work, Work::Reading | Work::Calculating) {
        let answer = answers.recv().await.expect("an answer");
        app.update(answer).spawn(sender.clone());
    }
}

/// The window with the filters of these headphones ready.
pub(crate) async fn ready(app: &mut App, name: &str) {
    drop(tell(app, AutoMsg::Open));
    drop(tell(app, AutoMsg::Choose(entry(name))));
    let task = downloaded(app);
    finish(app, task).await;
    let work = &window(app).work;
    assert!(matches!(work, Work::Done(_)), "{work:?}");
}

async fn import(app: &mut App, slot: Slot, path: &Path) {
    let number = window(app).number;
    let task = tell(app, AutoMsg::Picked(number, slot, Some(path.into())));
    finish(app, task).await;
}

#[tokio::test]
async fn nothing_is_heard_before_create_and_undo_brings_the_sound_back() {
    let mut app = app().await;
    let _ = app.update_sound(SoundMsg::Equalizer([2.0; 10]));
    let before = app.config().audio;
    ready(&mut app, "Sennheiser HD 600").await;
    assert_eq!(app.config().audio, before);
    assert_eq!(
        window(&app).preset_name(),
        "Sennheiser HD 600 – Harman over-ear 2018"
    );

    let Work::Done(correction) = window(&app).work.clone() else {
        unreachable!()
    };
    drop(tell(&mut app, AutoMsg::Create));
    let audio = app.config().audio;
    assert!(window(&app).created);
    assert_eq!(audio.equalizer_points, correction.filters);
    assert_eq!(audio.preamp, correction.preamp(audio.preamp_fit));
    let made = tuned(&audio).expect("tuned");
    assert_eq!(made.headphones, "Sennheiser HD 600");
    assert_eq!(target_name(made), "Harman over-ear 2018");

    drop(app.update_sound(SoundMsg::Preset(PresetMsg::Undo(List::Filters))));
    let audio = app.config().audio;
    assert_eq!(audio.equalizer, before.equalizer);
    assert_eq!(audio.equalizer_points, before.equalizer_points);
    assert_eq!(audio.equalizer_expert, before.equalizer_expert);
    assert!(tuned(&audio).is_none());
    app.services.engine.shutdown();
}

#[tokio::test]
async fn the_choices_are_remembered_until_the_filters_change() {
    let mut app = app().await;
    ready(&mut app, "Sennheiser HD 600").await;
    drop(tell(&mut app, AutoMsg::Create));
    drop(tell(&mut app, AutoMsg::Close));

    // As after a restart.
    let folder = tempfile::tempdir().expect("a folder");
    let file = folder.path().join("config.toml");
    app.config().save(&file).expect("the settings");
    let read = am_config::Config::load_strict(&file).expect("the same settings");
    assert!(tuned(&read.audio).is_some());
    app.services.config.lock().audio = read.audio.clone();
    drop(tell(&mut app, AutoMsg::Open));
    let chosen = window(&app).headphones.as_ref().expect("headphones");
    assert_eq!(chosen.name(), "Sennheiser HD 600");
    let target = window(&app).target.as_ref().expect("a target");
    assert_eq!(target.name(), "Harman over-ear 2018");
    drop(tell(&mut app, AutoMsg::Close));

    // The preamp is not one of the filters.
    let audio = &read.audio;
    let with = |change: fn(&mut AudioConfig)| {
        let mut audio = audio.clone();
        change(&mut audio);
        tuned(&audio).is_some()
    };
    assert!(with(|audio| audio.preamp -= 2.0));
    assert!(!with(|audio| audio.equalizer_points[0].gain += 1.0));
    assert!(!with(|audio| audio.equalizer_expert = false));
    assert!(!with(|audio| audio.equalizer_on = false));

    // What is no longer tuned opens empty.
    app.services.config.lock().audio.equalizer_on = false;
    drop(tell(&mut app, AutoMsg::Open));
    assert!(window(&app).headphones.is_none());
    app.services.engine.shutdown();
}

#[tokio::test]
async fn late_answers_are_for_nobody() {
    let mut app = app().await;
    drop(tell(&mut app, AutoMsg::Open));
    drop(tell(&mut app, AutoMsg::Choose(entry("Sennheiser HD 600"))));
    let old = app.sound.auto_eq.last;
    let cancel = window(&app).step.as_ref().expect("a step").cancel.clone();
    drop(tell(&mut app, AutoMsg::Choose(entry("Sennheiser HD 650"))));
    assert!(cancel.load(Ordering::Relaxed));
    let curve = Arc::new(Response::read(HD600).expect("the measurement"));
    let late = AutoMsg::Read(old, Slot::Headphones, Ok(curve.clone()));
    drop(tell(&mut app, late.clone()));
    assert!(matches!(window(&app).work, Work::Downloading));

    // Closing stops what calculates.
    let task = downloaded(&mut app);
    drop(task);
    let number = app.sound.auto_eq.last;
    let target = AutoMsg::Read(number, Slot::Target, Ok(curve));
    drop(tell(&mut app, target));
    assert!(matches!(window(&app).work, Work::Calculating));
    let number = app.sound.auto_eq.last;
    let step = window(&app).step.as_ref().expect("a step");
    let (cancel, waiting) = (step.cancel.clone(), step.waiting.clone());
    drop(tell(&mut app, AutoMsg::Close));
    assert!(cancel.load(Ordering::Relaxed) && waiting.is_aborted());
    drop(tell(&mut app, late));
    let failed = Err(Failure::Broken);
    drop(tell(&mut app, AutoMsg::Corrected(number, failed.clone())));
    assert!(app.sound.auto_eq.window.is_none());

    // Nor do they reach the window opened next, nor does a file.
    drop(tell(&mut app, AutoMsg::Open));
    drop(tell(&mut app, AutoMsg::Corrected(number, failed)));
    let picked = AutoMsg::Picked(number, Slot::Headphones, Some("old.csv".into()));
    drop(tell(&mut app, picked));
    assert!(matches!(window(&app).work, Work::Waiting));
    assert!(window(&app).headphones.is_none());
    app.services.engine.shutdown();
}

#[tokio::test]
async fn a_failed_download_can_be_tried_again() {
    let mut app = app().await;
    drop(tell(&mut app, AutoMsg::Open));
    drop(tell(&mut app, AutoMsg::Choose(entry("Sennheiser HD 600"))));
    failed(&mut app);
    // Without filters there is nothing to create.
    drop(tell(&mut app, AutoMsg::Create));
    assert!(app.config().audio.auto_eq.is_none());
    drop(tell(&mut app, AutoMsg::Retry));
    let task = downloaded(&mut app);
    finish(&mut app, task).await;
    assert!(matches!(window(&app).work, Work::Done(_)));
    app.services.engine.shutdown();
}

#[tokio::test]
async fn files_are_imported_or_told_why_not() {
    let mut app = app().await;
    let folder = tempfile::tempdir().expect("a folder");
    let good = folder.path().join("My pair.csv");
    std::fs::write(&good, HD600).expect("the measurement");
    let bad = folder.path().join("Letter.txt");
    std::fs::write(&bad, "Dear diary,\nnothing to hear.").expect("the letter");

    drop(tell(&mut app, AutoMsg::Open));
    import(&mut app, Slot::Headphones, &bad).await;
    let Work::Failed(failure) = window(&app).work else {
        panic!("a letter is no measurement");
    };
    assert!(failure.text().starts_with("This isn't a measurement."));
    import(&mut app, Slot::Headphones, &folder.path().join("gone.csv")).await;
    let gone = Failure::NoFile;
    assert!(matches!(window(&app).work, Work::Failed(failure) if failure == gone));

    // It is not known how they are worn.
    import(&mut app, Slot::Headphones, &good).await;
    assert!(matches!(window(&app).work, Work::Waiting));
    assert!(window(&app).worn.is_none() && window(&app).target.is_none());
    let task = tell(&mut app, AutoMsg::Worn(Kind::OverEar));
    finish(&mut app, task).await;
    assert!(matches!(window(&app).work, Work::Done(_)));
    assert_eq!(window(&app).preset_name(), "My pair – Harman over-ear 2018");

    let target = folder.path().join("My target.csv");
    let text = include_bytes!("../../../am-audio/tests/assets/headphone/harman-over-ear-2018.csv");
    std::fs::write(&target, text).expect("the target");
    import(&mut app, Slot::Target, &target).await;
    assert_eq!(window(&app).preset_name(), "My pair – My target");
    drop(tell(&mut app, AutoMsg::Create));
    let audio = app.config().audio;
    let made = tuned(&audio).expect("tuned");
    assert_eq!(target_name(made), "My target");
    let task = tell(&mut app, AutoMsg::Open);
    finish(&mut app, task).await;
    assert_eq!(window(&app).preset_name(), "My pair – My target");
    assert_eq!(window(&app).worn, Some(Kind::OverEar));
    app.services.engine.shutdown();
}

#[tokio::test]
async fn a_taken_name_is_replaced_only_when_asked() {
    let mut app = app().await;
    let old = SavedFilters {
        name: "Mine".into(),
        preamp: 0.0,
        points: vec![Default::default()],
    };
    let presets = vec![old];
    app.services.config.lock().audio.filter_presets = presets.clone();
    ready(&mut app, "Sennheiser HD 600").await;
    let save = |replace| AutoMsg::Save {
        name: "Mine".into(),
        replace,
    };
    // Not before the filters are used.
    drop(tell(&mut app, save(true)));
    assert_eq!(app.config().audio.filter_presets, presets);
    drop(tell(&mut app, AutoMsg::Create));
    drop(tell(&mut app, save(false)));
    assert!(app.sound.auto_eq.window.is_some());
    assert_eq!(app.config().audio.filter_presets, presets);
    drop(tell(&mut app, save(true)));
    assert!(app.sound.auto_eq.window.is_none());
    let audio = app.config().audio;
    assert_eq!(audio.filter_presets.len(), 1);
    assert_eq!(audio.filter_presets[0].points, audio.equalizer_points);

    // Resetting the page forgets the headphones, not the preset.
    drop(app.reset_settings(Page::Effects));
    let audio = app.config().audio;
    assert!(audio.auto_eq.is_none() && audio.filter_presets.len() == 1);
    app.services.engine.shutdown();
}

/// The name offered has to be one that can be saved.
#[test]
fn every_offered_name_fits() {
    let audio = AudioConfig::default();
    for entry in list::entries() {
        for target in targets(entry.kind) {
            let name = format!("{} – {}", entry.name, target.name);
            assert_eq!(check(&audio, List::Filters, &name, None), Ok(()), "{name}");
        }
    }
}
