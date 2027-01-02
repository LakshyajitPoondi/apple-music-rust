//! Auto EQ: the filters that bring the user's headphones to a target sound.
//!
//! The measurement is downloaded or read from a file, and the filters are
//! worked out, away from the interface and from the sound. Each step carries
//! the number it was begun with: once something else is chosen, or the window
//! is closed, it is stopped, and its answer is for nobody.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use am_audio::headphone::{correct, Correction, HeadphoneError, Response, LIMIT};
use am_config::AudioConfig;
use am_headphones::download::{self, Error};
use am_headphones::list::{self, Entry};
use am_headphones::target::{targets, Target};
use am_headphones::Kind;
use futures_util::future::{abortable, AbortHandle};

use crate::eq_presets::{check, Kind as List, PresetMsg, Refusal};
use crate::lang::{fill, known, tr};
use crate::song_sound::SoundMsg;
use crate::{local_editor, App, Message, Task};

/// The files a measurement or a target can be in.
const FILES: [&str; 2] = ["csv", "txt"];
/// The most one of them can be, in bytes: some programs write many points.
const BIGGEST: u64 = 8 << 20;
/// Whether the system can ask for a file.
pub(crate) const IMPORTS: bool = cfg!(any(windows, target_os = "linux", target_os = "android"));

/// The two curves the filters are made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Headphones,
    Target,
}

#[derive(Debug, Clone)]
pub enum AutoMsg {
    /// With the choices of the filters heard now, if they were made here.
    Open,
    Close,
    Choose(&'static Entry),
    /// How imported headphones are worn.
    Worn(Kind),
    Aim(&'static Target),
    Import(Slot),
    /// The file chosen in the window with this number, unless none was.
    Picked(u64, Slot, Option<PathBuf>),
    Read(u64, Slot, Result<Arc<Response>, Failure>),
    Corrected(u64, Result<Arc<Correction>, Failure>),
    /// A step ended because nobody waits for it.
    Stopped,
    Retry,
    /// Uses the filters. Until then the sound stays as it is.
    Create,
    Save {
        name: String,
        replace: bool,
    },
}

/// Why there is no curve or no filters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Failure {
    Download(Error),
    /// The file is gone, or can't be opened.
    NoFile,
    BigFile,
    File(HeadphoneError),
    Filters(HeadphoneError),
    /// The step broke off.
    Broken,
}

impl Failure {
    pub(crate) fn text(self) -> String {
        let hertz = |value: f64| format!("{value:.0}");
        match self {
            Self::Download(Error::Offline) => {
                tr("The measurement can't be downloaded. Check the connection and try again.")
                    .into()
            }
            Self::Download(Error::NotFound) => {
                tr("This measurement isn't online any more. Choose another one.").into()
            }
            Self::Download(Error::Refused(code)) => fill(
                "The site with the measurements doesn't answer now (error {0}). Try again later.",
                &[&code],
            ),
            Self::Download(Error::TooBig | Error::Unreadable(_)) => {
                tr("This measurement can't be read. Choose another one.").into()
            }
            Self::NoFile => tr("The file can't be opened. Choose it again.").into(),
            Self::BigFile => tr("The file is too big to be a measurement.").into(),
            Self::File(HeadphoneError::TooShort(from, to)) => fill(
                "The file goes from {0} Hz to {1} Hz. It has to cover at least 100 Hz to 8000 Hz.",
                &[&hertz(from), &hertz(to)],
            ),
            Self::File(HeadphoneError::Hole(from, to)) => fill(
                "The file has nothing between {0} Hz and {1} Hz.",
                &[&hertz(from), &hertz(to)],
            ),
            Self::File(_) => tr(
                "This isn't a measurement. The file needs a frequency and a level on each line.",
            )
            .into(),
            Self::Filters(HeadphoneError::TooSlow) => {
                tr("Calculating took too long. Try again.").into()
            }
            Self::Filters(_) | Self::Broken => tr("The EQ can't be calculated. Try again.").into(),
        }
    }
}

/// Where a curve comes from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Source<T: 'static> {
    Listed(&'static T),
    File(PathBuf),
}

impl<T> Source<T> {
    fn file(&self) -> Option<PathBuf> {
        match self {
            Self::Listed(_) => None,
            Self::File(path) => Some(path.clone()),
        }
    }
}

/// One of the two choices.
#[derive(Debug, Clone)]
pub(crate) struct Choice<T: 'static> {
    pub(crate) from: Source<T>,
    /// Once it was downloaded or read.
    curve: Option<Arc<Response>>,
}

impl<T> Choice<T> {
    fn new(from: Source<T>) -> Self {
        Self { from, curve: None }
    }
}

impl Choice<Entry> {
    pub(crate) fn name(&self) -> String {
        match &self.from {
            Source::Listed(entry) => entry.name.into(),
            Source::File(path) => stem(path),
        }
    }
}

impl Choice<Target> {
    pub(crate) fn name(&self) -> String {
        match &self.from {
            Source::Listed(target) => tr(target.name).into(),
            Source::File(path) => stem(path),
        }
    }
}

/// The name of a file without its ending.
fn stem(path: &Path) -> String {
    let name = path.file_stem().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// What goes on in the window.
#[derive(Debug, Clone, Default)]
pub(crate) enum Work {
    /// Something has to be chosen first.
    #[default]
    Waiting,
    Downloading,
    Reading,
    Calculating,
    Failed(Failure),
    Done(Arc<Correction>),
}

/// A step that ends when it is dropped.
#[derive(Debug)]
struct Step {
    /// Stops what waits: the network.
    waiting: AbortHandle,
    /// Stops what calculates.
    cancel: Arc<AtomicBool>,
}

impl Drop for Step {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.waiting.abort();
    }
}

#[derive(Debug, Default)]
pub(crate) struct Window {
    /// Tells it apart from the ones before.
    pub(crate) number: u64,
    pub(crate) headphones: Option<Choice<Entry>>,
    /// Not known yet for a file.
    pub(crate) worn: Option<Kind>,
    pub(crate) target: Option<Choice<Target>>,
    pub(crate) work: Work,
    step: Option<Step>,
    /// The system is asking for a file.
    pub(crate) picking: bool,
    /// The filters shown are in use.
    pub(crate) created: bool,
}

/// What is remembered while the app is open.
#[derive(Debug, Default)]
pub(crate) struct AutoEq {
    pub(crate) window: Option<Window>,
    /// The last number given, to a window or to a step.
    last: u64,
}

impl Window {
    /// The name offered for the preset.
    pub(crate) fn preset_name(&self) -> String {
        let headphones = self.headphones.as_ref().map(|choice| choice.name());
        let target = self.target.as_ref().map(|choice| choice.name());
        let both = [headphones, target].into_iter().flatten();
        both.collect::<Vec<_>>().join(" – ")
    }

    /// Takes the recommended target, unless the one there suits `kind` or is
    /// the user's own.
    fn wear(&mut self, kind: Option<Kind>) {
        self.worn = kind;
        let Some(kind) = kind else {
            return;
        };
        let suits = |target: &Choice<Target>| match target.from {
            Source::Listed(target) => target.kind == kind,
            Source::File(_) => true,
        };
        if !self.target.as_ref().is_some_and(suits) {
            let recommended = targets(kind).find(|target| target.recommended());
            self.target = recommended.map(|target| Choice::new(Source::Listed(target)));
        }
    }

    /// The choices the filters were made with. What is no longer in the list
    /// has to be chosen again.
    fn with(made: &am_config::AutoEq) -> Self {
        let kind = if made.over_ear {
            Kind::OverEar
        } else {
            Kind::InEar
        };
        let listed = || {
            let same = |entry: &&Entry| {
                entry.name == made.headphones
                    && Some(entry.reviewer) == made.reviewer.as_deref()
                    && entry.kind == kind
            };
            list::entries().iter().find(same).map(Source::Listed)
        };
        let headphones = made.headphones_file.clone().map(Source::File);
        let target = || {
            let same = |target: &&Target| target.name == made.target;
            targets(kind).find(same).map(Source::Listed)
        };
        let target = made.target_file.clone().map(Source::File).or_else(target);
        let mut window = Self {
            headphones: headphones.or_else(listed).map(Choice::new),
            target: target.map(Choice::new),
            ..Self::default()
        };
        if window.headphones.is_some() {
            window.wear(Some(kind));
        } else {
            window.target = None;
        }
        window
    }
}

/// The choices behind the filters heard now, if they are still the ones made
/// here. The preamp can be moved meanwhile.
pub(crate) fn tuned(audio: &AudioConfig) -> Option<&am_config::AutoEq> {
    let made = audio.auto_eq.as_ref()?;
    let same = audio.equalizer_on
        && audio.equalizer_expert
        && !made.points.is_empty()
        && made.points == audio.equalizer_points;
    same.then_some(made)
}

/// The name of the target, in the language of now if it came with the app.
pub(crate) fn target_name(made: &am_config::AutoEq) -> String {
    match made.target_file {
        Some(_) => made.target.clone(),
        None => known(made.target.clone()),
    }
}

/// Reads a file chosen by the user.
fn read(path: &Path) -> Result<Response, Failure> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).map_err(|_| Failure::NoFile)?;
    let mut file = file.take(BIGGEST + 1);
    file.read_to_end(&mut bytes).map_err(|_| Failure::NoFile)?;
    if bytes.len() as u64 > BIGGEST {
        return Err(Failure::BigFile);
    }
    Response::read(&bytes).map_err(Failure::File)
}

type Reader = Box<dyn FnOnce() -> Result<Response, Failure> + Send>;

/// Runs `work` where it can take its time.
async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<Arc<T>, Failure> {
    let done = tokio::task::spawn_blocking(work).await;
    done.unwrap_or(Err(Failure::Broken)).map(Arc::new)
}

fn message(message: AutoMsg) -> Message {
    Message::Sound(SoundMsg::Auto(message))
}

impl App {
    /// Does the next thing that is missing, in the place of what was going on.
    fn next_step(&mut self) -> Task<Message> {
        let auto = &mut self.sound.auto_eq;
        let Some(window) = &mut auto.window else {
            return Task::none();
        };
        // Whatever was going on ends here.
        window.step = None;
        window.created = false;
        window.work = Work::Waiting;
        let Some(headphones) = &window.headphones else {
            return Task::none();
        };
        auto.last += 1;
        let number = auto.last;
        let cancel = Arc::new(AtomicBool::new(false));
        let step = |waiting| Step {
            waiting,
            cancel: cancel.clone(),
        };
        let read_it = |from: Reader, slot| {
            let (work, handle) = abortable(aside(from));
            let task = Task::perform(work, move |done| {
                message(done.map_or(AutoMsg::Stopped, |done| AutoMsg::Read(number, slot, done)))
            });
            (task, handle)
        };
        let Some(measured) = headphones.curve.clone() else {
            let (task, handle) = match &headphones.from {
                Source::File(path) => {
                    window.work = Work::Reading;
                    let path = path.clone();
                    read_it(Box::new(move || read(&path)), Slot::Headphones)
                }
                Source::Listed(entry) => {
                    window.work = Work::Downloading;
                    let entry = *entry;
                    let cache = self.services.paths.cache_dir.clone();
                    let (work, handle) = abortable(async move {
                        let done = download::measurement(&cache, entry).await;
                        done.map(Arc::new).map_err(Failure::Download)
                    });
                    let task = Task::perform(work, move |done| {
                        let read = |done| AutoMsg::Read(number, Slot::Headphones, done);
                        message(done.map_or(AutoMsg::Stopped, read))
                    });
                    (task, handle)
                }
            };
            window.step = Some(step(handle));
            return task;
        };
        // Until it is known how they are worn there is no target.
        let Some(target) = window.target.as_ref().filter(|_| window.worn.is_some()) else {
            return Task::none();
        };
        let Some(wanted) = target.curve.clone() else {
            window.work = Work::Reading;
            let from: Reader = match &target.from {
                Source::File(path) => {
                    let path = path.clone();
                    Box::new(move || read(&path))
                }
                Source::Listed(target) => {
                    let target = *target;
                    Box::new(move || target.response().map_err(Failure::File))
                }
            };
            let (task, handle) = read_it(from, Slot::Target);
            window.step = Some(step(handle));
            return task;
        };
        window.work = Work::Calculating;
        let stop = cancel.clone();
        let (work, handle) = abortable(aside(move || {
            correct(&measured, &wanted, &stop, LIMIT).map_err(Failure::Filters)
        }));
        window.step = Some(step(handle));
        Task::perform(work, move |done| {
            let corrected = |done| AutoMsg::Corrected(number, done);
            message(done.map_or(AutoMsg::Stopped, corrected))
        })
    }

    /// The window, if the step with this `number` is still the last one.
    fn waiting_for(&mut self, number: u64) -> Option<&mut Window> {
        let auto = &mut self.sound.auto_eq;
        let window = auto.window.as_mut().filter(|_| number == auto.last)?;
        // It answered: there is nothing to stop any more.
        window.step.take().map(|_| window)
    }

    pub(crate) fn update_auto_eq(&mut self, message_now: AutoMsg) -> Task<Message> {
        match message_now {
            AutoMsg::Open => {
                let audio = self.config().audio;
                let mut window = tuned(&audio).map(Window::with).unwrap_or_default();
                let auto = &mut self.sound.auto_eq;
                auto.last += 1;
                window.number = auto.last;
                auto.window = Some(window);
                self.next_step()
            }
            AutoMsg::Close => {
                self.sound.auto_eq.window = None;
                Task::none()
            }
            AutoMsg::Choose(entry) => {
                let Some(window) = &mut self.sound.auto_eq.window else {
                    return Task::none();
                };
                window.headphones = Some(Choice::new(Source::Listed(entry)));
                window.wear(Some(entry.kind));
                self.next_step()
            }
            AutoMsg::Worn(kind) => {
                let Some(window) = &mut self.sound.auto_eq.window else {
                    return Task::none();
                };
                window.wear(Some(kind));
                self.next_step()
            }
            AutoMsg::Aim(target) => {
                let Some(window) = &mut self.sound.auto_eq.window else {
                    return Task::none();
                };
                window.target = Some(Choice::new(Source::Listed(target)));
                self.next_step()
            }
            AutoMsg::Import(slot) => {
                let Some(window) = &mut self.sound.auto_eq.window else {
                    return Task::none();
                };
                if std::mem::replace(&mut window.picking, true) {
                    return Task::none();
                }
                let number = window.number;
                let title = match slot {
                    Slot::Headphones => tr("Choose the measurement"),
                    Slot::Target => tr("Choose the target"),
                };
                Task::perform(local_editor::open(title, &FILES), move |path| {
                    message(AutoMsg::Picked(number, slot, path))
                })
            }
            AutoMsg::Picked(number, slot, path) => {
                let window = self.sound.auto_eq.window.as_mut();
                let Some(window) = window.filter(|window| window.number == number) else {
                    return Task::none();
                };
                window.picking = false;
                let Some(path) = path else {
                    return Task::none();
                };
                match slot {
                    Slot::Headphones => {
                        window.headphones = Some(Choice::new(Source::File(path)));
                        window.wear(None);
                    }
                    Slot::Target => window.target = Some(Choice::new(Source::File(path))),
                }
                self.next_step()
            }
            AutoMsg::Read(number, slot, done) => {
                let Some(window) = self.waiting_for(number) else {
                    return Task::none();
                };
                let curve = match done {
                    Ok(curve) => Some(curve),
                    Err(failure) => {
                        window.work = Work::Failed(failure);
                        return Task::none();
                    }
                };
                match slot {
                    Slot::Headphones => {
                        if let Some(choice) = &mut window.headphones {
                            choice.curve = curve;
                        }
                    }
                    Slot::Target => {
                        if let Some(choice) = &mut window.target {
                            choice.curve = curve;
                        }
                    }
                }
                self.next_step()
            }
            AutoMsg::Corrected(number, done) => {
                if let Some(window) = self.waiting_for(number) {
                    window.work = match done {
                        Ok(correction) => Work::Done(correction),
                        Err(failure) => Work::Failed(failure),
                    };
                }
                Task::none()
            }
            AutoMsg::Stopped => Task::none(),
            AutoMsg::Retry => self.next_step(),
            AutoMsg::Create => {
                self.create_auto_eq();
                Task::none()
            }
            AutoMsg::Save { name, replace } => {
                let window = self.sound.auto_eq.window.as_ref();
                if !window.is_some_and(|window| window.created) {
                    return Task::none();
                }
                let checked = check(&self.config().audio, List::Filters, &name, None);
                // Refused, it is told and the window stays.
                let saved = checked.is_ok() || (replace && checked == Err(Refusal::Taken));
                if saved {
                    self.sound.auto_eq.window = None;
                }
                self.update_presets(PresetMsg::Save {
                    kind: List::Filters,
                    name,
                    replace,
                })
            }
        }
    }

    fn create_auto_eq(&mut self) {
        let Some(window) = &self.sound.auto_eq.window else {
            return;
        };
        let (Work::Done(correction), Some(headphones), Some(target)) =
            (&window.work, &window.headphones, &window.target)
        else {
            return;
        };
        let reviewer = match headphones.from {
            Source::Listed(entry) => Some(entry.reviewer.into()),
            Source::File(_) => None,
        };
        let made = am_config::AutoEq {
            headphones: headphones.name(),
            reviewer,
            headphones_file: headphones.from.file(),
            over_ear: window.worn == Some(Kind::OverEar),
            target: match target.from {
                // In English: the language can change.
                Source::Listed(target) => target.name.into(),
                Source::File(_) => target.name(),
            },
            target_file: target.from.file(),
            points: Vec::new(),
        };
        let correction = correction.clone();
        let fit = self.config().audio.preamp_fit;
        self.apply_filters(correction.preamp(fit), correction.filters.clone());
        {
            let audio = &mut self.services.config.lock().audio;
            audio.auto_eq = Some(am_config::AutoEq {
                points: audio.equalizer_points.clone(),
                ..made
            });
        }
        if let Some(window) = &mut self.sound.auto_eq.window {
            window.created = true;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
