//! The microphone, open only while a `Recorder` exists. It lives on its own thread, so a
//! slow or missing device never holds up the window; dropping the `Recorder` closes it.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat};

/// Kept from just before the press, so the first word isn't clipped.
const PRE_ROLL_SECS: f32 = 0.3;
/// Loudness readings a second, for drawing the level.
pub const READINGS_PER_SEC: u32 = 40;
/// Readings remembered: enough to cross a wide window.
const REMEMBERED: usize = 400;
/// This long with nothing but exact zeros means muted or blocked: a real room is never that quiet.
const DEAD_SECS: f32 = 2.0;

#[derive(Clone, PartialEq, Debug)]
pub enum Trouble {
    NoMicrophone,
    Blocked,
    /// It was unplugged, or the chosen one isn't there.
    Gone,
    Busy,
    Other(String),
}

impl Trouble {
    pub fn words(&self) -> String {
        match self {
            Trouble::NoMicrophone => "There's no microphone on this computer. Plug one in, then try again.".into(),
            Trouble::Blocked if cfg!(windows) => {
                "Windows is blocking the microphone. In its privacy settings, turn on microphone access and let desktop apps use it.".into()
            }
            Trouble::Blocked => "This computer is blocking the microphone. Allow Heyra Bench to use it in the privacy settings.".into(),
            Trouble::Gone => "That microphone isn't connected any more. Plug it back in or choose another.".into(),
            Trouble::Busy => "Another program is using the microphone. Close it, then try again.".into(),
            Trouble::Other(e) => format!("The microphone wouldn't start: {e}"),
        }
    }
}

impl From<cpal::Error> for Trouble {
    fn from(e: cpal::Error) -> Self {
        // Windows' "access denied" (0x80070005) reaches us only as a number in the message.
        let denied = e.to_string().contains("-2147024891") || e.to_string().contains("0x80070005");
        match e.kind() {
            _ if denied => Trouble::Blocked,
            ErrorKind::PermissionDenied => Trouble::Blocked,
            ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => Trouble::Gone,
            ErrorKind::DeviceBusy => Trouble::Busy,
            _ => Trouble::Other(e.to_string()),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Opening,
    Live,
    Failed(Trouble),
}

/// A microphone to choose from.
#[derive(Clone, PartialEq, Debug)]
pub struct Mic {
    pub id: String,
    pub name: String,
}

/// Every microphone, and which one the computer uses by default. Asks the system, so not for the UI thread.
pub fn mics() -> (Vec<Mic>, Option<String>) {
    let host = cpal::default_host();
    let mics = host.input_devices().into_iter().flatten().filter_map(|d| describe(&d)).collect();
    (mics, host.default_input_device().and_then(|d| describe(&d)).map(|m| m.name))
}

fn describe(device: &cpal::Device) -> Option<Mic> {
    Some(Mic { id: device.id().ok()?.to_string(), name: device.description().ok()?.name().to_string() })
}

/// What the audio thread fills and the screen reads.
struct Tape {
    state: State,
    rate: u32,
    recording: bool,
    take: Vec<f32>,
    /// Loudness 0..1 over time, and whether it was being recorded.
    readings: VecDeque<(f32, bool)>,
    /// The reading being gathered: sum of squares, samples.
    sum: f32,
    count: usize,
    /// Samples of exact silence in a row.
    zeros: usize,
}

impl Tape {
    fn new() -> Self {
        Tape {
            state: State::Opening,
            rate: 0,
            recording: false,
            take: Vec::new(),
            readings: VecDeque::new(),
            sum: 0.0,
            count: 0,
            zeros: 0,
        }
    }

    fn live(&mut self, rate: u32) {
        (self.state, self.rate) = (State::Live, rate);
    }

    /// Mono samples, as they arrive.
    fn hear(&mut self, fresh: impl Iterator<Item = f32>) {
        let per_reading = (self.rate / READINGS_PER_SEC).max(1) as usize;
        for x in fresh {
            self.take.push(x);
            self.zeros = if x == 0.0 { self.zeros + 1 } else { 0 };
            self.sum += x * x;
            self.count += 1;
            if self.count == per_reading {
                self.readings.push_back((loudness((self.sum / self.count as f32).sqrt()), self.recording));
                (self.sum, self.count) = (0.0, 0);
                if self.readings.len() > REMEMBERED {
                    self.readings.pop_front();
                }
            }
        }
        let pre_roll = (self.rate as f32 * PRE_ROLL_SECS) as usize;
        if !self.recording && self.take.len() > pre_roll {
            let excess = self.take.len() - pre_roll;
            self.take.drain(..excess);
        }
    }
}

/// How loud something sounds, 0..1: decibels, from a quiet room to full voice.
pub fn loudness(rms: f32) -> f32 {
    ((20.0 * rms.max(1e-6).log10() + 54.0) / 46.0).clamp(0.0, 1.0)
}

pub struct Recorder {
    tape: Arc<Mutex<Tape>>,
    /// Dropped with the recorder, which tells the thread to close the microphone.
    _open: Sender<()>,
}

impl Recorder {
    /// Open a microphone by its id, or the computer's default. Returns at once; watch `state`.
    pub fn open(id: Option<String>) -> Recorder {
        Recorder::start(move |tape, closed| {
            match open(id.as_deref(), &tape) {
                Ok(_stream) => while closed.recv().is_ok() {},
                Err(e) => tape.lock().unwrap().state = State::Failed(e),
            }
        })
    }

    fn start(work: impl FnOnce(Arc<Mutex<Tape>>, Receiver<()>) + Send + 'static) -> Recorder {
        let tape = Arc::new(Mutex::new(Tape::new()));
        let (_open, closed) = channel();
        let theirs = tape.clone();
        std::thread::spawn(move || work(theirs, closed));
        Recorder { tape, _open }
    }

    /// Made-up speech in place of a microphone, for looking at the screen.
    #[cfg(debug_assertions)]
    pub fn pretend() -> Recorder {
        Recorder::start(|tape, closed| {
            const RATE: u32 = 48_000;
            // Made first: it takes a moment, and live means sound is coming in.
            let sound = pretend_speech(60.0, RATE);
            tape.lock().unwrap().live(RATE);
            for piece in sound.chunks(RATE as usize / 100).cycle() {
                tape.lock().unwrap().hear(piece.iter().copied());
                if closed.recv_timeout(std::time::Duration::from_millis(10)) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                    return;
                }
            }
        })
    }

    pub fn state(&self) -> State {
        self.tape.lock().unwrap().state.clone()
    }

    /// Only exact silence is coming in: muted, or quietly blocked.
    pub fn dead(&self) -> bool {
        let t = self.tape.lock().unwrap();
        t.state == State::Live && t.zeros as f32 > t.rate as f32 * DEAD_SECS
    }

    /// Loudness readings, oldest first, and how far through the next one we are (0..1).
    pub fn readings(&self) -> (Vec<(f32, bool)>, f32) {
        let t = self.tape.lock().unwrap();
        let per_reading = (t.rate / READINGS_PER_SEC).max(1);
        (t.readings.iter().copied().collect(), t.count as f32 / per_reading as f32)
    }

    pub fn begin(&self) {
        self.tape.lock().unwrap().recording = true;
    }

    /// Seconds in this take so far.
    pub fn seconds(&self) -> f32 {
        let t = self.tape.lock().unwrap();
        if t.recording && t.rate > 0 { t.take.len() as f32 / t.rate as f32 } else { 0.0 }
    }

    /// Stop, and hand back the take: mono, and its rate.
    pub fn end(&self) -> (Vec<f32>, u32) {
        let mut t = self.tape.lock().unwrap();
        t.recording = false;
        (std::mem::take(&mut t.take), t.rate)
    }
}

fn open(id: Option<&str>, tape: &Arc<Mutex<Tape>>) -> Result<cpal::Stream, Trouble> {
    let host = cpal::default_host();
    let device = match id {
        Some(want) => host
            .input_devices()?
            .find(|d| d.id().is_ok_and(|id| id.to_string() == want))
            .ok_or(Trouble::Gone)?,
        None => host.default_input_device().ok_or(Trouble::NoMicrophone)?,
    };
    let config = device.default_input_config()?;
    let (rate, channels, format) = (config.sample_rate() as u32, config.channels() as usize, config.sample_format());
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, config.into(), channels, tape.clone()),
        SampleFormat::I16 => build::<i16>(&device, config.into(), channels, tape.clone()),
        SampleFormat::I32 => build::<i32>(&device, config.into(), channels, tape.clone()),
        other => return Err(Trouble::Other(format!("it uses a format we can't read ({other})"))),
    }?;
    tape.lock().unwrap().rate = rate;
    stream.play()?;
    // Unless it has already failed.
    let mut t = tape.lock().unwrap();
    if t.state == State::Opening {
        t.live(rate);
    }
    drop(t);
    Ok(stream)
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    tape: Arc<Mutex<Tape>>,
) -> Result<cpal::Stream, Trouble>
where
    T: cpal::SizedSample,
    f32: FromSample<T>,
{
    let failed = tape.clone();
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &_| {
            let mono = data.chunks(channels).map(|f| f.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / channels as f32);
            tape.lock().unwrap().hear(mono);
        },
        move |e: cpal::Error| match e.kind() {
            // Said in passing; the sound keeps coming.
            ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied | ErrorKind::Xrun => eprintln!("microphone: {e}"),
            _ => failed.lock().unwrap().state = State::Failed(e.into()),
        },
        None,
    )?;
    Ok(stream)
}

/// Something shaped like talking: syllables, words and breaths, with a little room noise.
#[cfg(any(test, debug_assertions))]
pub fn pretend_speech(secs: f32, rate: u32) -> Vec<f32> {
    let mut noise = 7u32;
    (0..(secs * rate as f32) as usize)
        .map(|i| {
            let t = i as f32 / rate as f32;
            let syllable = (t * 13.0).sin().max(0.0).powf(0.7) * (0.55 + 0.45 * (t * 2.9 + 1.0).sin());
            let phrase = ((t * 1.55).sin() + 0.75).clamp(0.0, 1.0);
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let hiss = (noise >> 16) as f32 / 65_536.0 - 0.5;
            let voice = (t * 880.0).sin() * 0.6 + (t * 1760.0).sin() * 0.3 + hiss * 0.3;
            voice * syllable * phrase * 0.35 + hiss * 0.006
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tape() -> Tape {
        let mut t = Tape::new();
        t.live(48_000);
        t
    }

    #[test]
    fn keeps_a_moment_from_before_the_press_and_no_more() {
        let mut t = tape();
        t.hear(pretend_speech(5.0, 48_000).into_iter());
        assert_eq!(t.take.len(), 14_400);
        t.recording = true;
        t.hear(pretend_speech(2.0, 48_000).into_iter());
        assert_eq!(t.take.len(), 14_400 + 96_000);
    }

    #[test]
    fn readings_follow_the_sound() {
        let mut t = tape();
        t.hear(std::iter::repeat_n(0.0001, 48_000));
        t.recording = true;
        t.hear((0..48_000).map(|i| (i as f32 * 0.05).sin() * 0.3));
        assert_eq!(t.readings.len(), 2 * READINGS_PER_SEC as usize);
        assert_eq!(t.readings[0], (0.0, false));
        assert!(t.readings[79].0 > 0.7 && t.readings[79].1);
        // Never more than the screen needs.
        t.hear(std::iter::repeat_n(0.1, 48_000 * 20));
        assert_eq!(t.readings.len(), REMEMBERED);
    }

    #[test]
    fn a_muted_microphone_is_noticed_and_a_quiet_room_isnt() {
        let recorder = Recorder { tape: Arc::new(Mutex::new(tape())), _open: channel().0 };
        recorder.tape.lock().unwrap().hear(std::iter::repeat_n(0.0, 48_000 * 3));
        assert!(recorder.dead());
        recorder.tape.lock().unwrap().hear(std::iter::once(0.00002));
        assert!(!recorder.dead());
    }

    #[test]
    fn blocked_is_told_apart_from_broken() {
        let e = |kind, m: &'static str| Trouble::from(cpal::Error::with_message(kind, m));
        assert_eq!(e(ErrorKind::BackendError, "Access is denied. (os error -2147024891)"), Trouble::Blocked);
        assert_eq!(e(ErrorKind::DeviceNotAvailable, "x"), Trouble::Gone);
        assert_eq!(e(ErrorKind::BackendError, "x"), Trouble::Other("x".into()));
    }

    #[test]
    fn closing_ends_the_thread() {
        let recorder = Recorder::pretend();
        let tape = Arc::downgrade(&recorder.tape);
        let live = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            recorder.state() == State::Live
        });
        assert!(live);
        recorder.begin();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (take, rate) = recorder.end();
        assert!(rate == 48_000 && !take.is_empty());
        drop(recorder);
        // A busy computer can take a moment to get round to it.
        let closed = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            tape.upgrade().is_none()
        });
        assert!(closed);
    }
}
