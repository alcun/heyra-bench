//! One sound output for the whole app. A clip's position is counted from the samples
//! handed to the speakers, so the waveform and the words follow what is heard.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

#[derive(Clone, Copy, PartialEq)]
pub enum Cue {
    /// A wrong word: a small dry tap.
    Tick,
    /// A run or a comparison is done: a low, soft chord.
    Done,
}

#[derive(Default)]
struct State {
    clip: Arc<Vec<f32>>,
    clip_rate: u32,
    /// Where in the clip we are, in clip samples.
    at: f64,
    playing: bool,
    /// A second track under the clip, sample for sample, and how loud: wanted, and now.
    bed: Arc<Vec<f32>>,
    bed_gain: f32,
    bed_now: f32,
    /// Eases to 1 while playing and to 0 when paused, so nothing clicks.
    gain: f32,
    cues: Vec<(Arc<Vec<f32>>, usize)>,
}

pub struct Player {
    state: Arc<Mutex<State>>,
    muted_cues: AtomicBool,
    out_rate: u32,
    _stream: Option<cpal::Stream>,
}

impl Player {
    pub fn new() -> Player {
        let state = Arc::new(Mutex::new(State::default()));
        let opened = open(state.clone());
        if let Err(e) = &opened {
            eprintln!("no sound: {e}");
        }
        let (stream, out_rate) = opened.map_or((None, 48_000), |(s, r)| (Some(s), r));
        Player { state, muted_cues: AtomicBool::new(false), out_rate, _stream: stream }
    }

    /// Is there anything to hear it on?
    pub fn has_output(&self) -> bool {
        self._stream.is_some()
    }

    /// Put a clip on, from the start, stopped.
    pub fn load(&self, samples: Arc<Vec<f32>>, rate: u32) {
        let mut s = self.state.lock().unwrap();
        (s.clip, s.clip_rate, s.at, s.playing, s.gain) = (samples, rate, 0.0, false, 0.0);
        (s.bed, s.bed_gain, s.bed_now) = Default::default();
    }

    /// Put a second track under the clip that's on, at the clip's own rate.
    pub fn set_bed(&self, samples: Arc<Vec<f32>>, gain: f32) {
        let mut s = self.state.lock().unwrap();
        (s.bed, s.bed_gain, s.bed_now) = (samples, gain, gain);
    }

    /// Turn the second track up or down as it plays.
    pub fn set_bed_gain(&self, gain: f32) {
        self.state.lock().unwrap().bed_gain = gain;
    }

    /// Is this the clip that's on? Another screen may have put its own there.
    pub fn holds(&self, samples: &Arc<Vec<f32>>) -> bool {
        Arc::ptr_eq(&self.state.lock().unwrap().clip, samples)
    }

    pub fn play(&self) {
        let mut s = self.state.lock().unwrap();
        if s.at >= s.clip.len() as f64 {
            s.at = 0.0;
        }
        s.playing = !s.clip.is_empty() && self._stream.is_some();
    }

    pub fn pause(&self) {
        self.state.lock().unwrap().playing = false;
    }

    pub fn seek(&self, secs: f32) {
        let mut s = self.state.lock().unwrap();
        s.at = (secs.max(0.0) as f64 * s.clip_rate as f64).min(s.clip.len() as f64);
        // Ease in again, or the jump clicks.
        s.gain = 0.0;
    }

    pub fn playing(&self) -> bool {
        self.state.lock().unwrap().playing
    }

    /// Seconds into the clip.
    pub fn position(&self) -> f32 {
        let s = self.state.lock().unwrap();
        if s.clip_rate == 0 { 0.0 } else { (s.at / s.clip_rate as f64) as f32 }
    }

    pub fn duration(&self) -> f32 {
        let s = self.state.lock().unwrap();
        if s.clip_rate == 0 { 0.0 } else { s.clip.len() as f32 / s.clip_rate as f32 }
    }

    pub fn set_cues(&self, on: bool) {
        self.muted_cues.store(!on, Ordering::Relaxed);
    }

    pub fn cues(&self) -> bool {
        !self.muted_cues.load(Ordering::Relaxed)
    }

    pub fn cue(&self, cue: Cue) {
        if !self.cues() || self._stream.is_none() {
            return;
        }
        let sound = match cue {
            Cue::Tick => tone(&[(1150.0, 0.05)], 0.006, 0.04, self.out_rate),
            Cue::Done => tone(&[(146.8, 0.07), (220.0, 0.05), (277.2, 0.035), (440.0, 0.015)], 0.55, 2.2, self.out_rate),
        };
        self.state.lock().unwrap().cues.push((Arc::new(sound), 0));
    }
}

/// Notes (pitch, loudness) struck together, dying away over `decay` seconds.
fn tone(notes: &[(f32, f32)], decay: f32, secs: f32, rate: u32) -> Vec<f32> {
    (0..(secs * rate as f32) as usize)
        .map(|i| {
            let t = i as f32 / rate as f32;
            let attack = (t / 0.004).min(1.0);
            let end = ((secs - t) / 0.02).clamp(0.0, 1.0);
            notes.iter().map(|&(hz, gain)| (std::f32::consts::TAU * hz * t).sin() * gain).sum::<f32>()
                * attack * end * (-t / decay).exp()
        })
        .collect()
}

fn open(state: Arc<Mutex<State>>) -> Result<(cpal::Stream, u32), String> {
    let device = cpal::default_host().default_output_device().ok_or("no speakers found")?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    let (rate, channels) = (config.sample_rate() as u32, config.channels() as usize);
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    // HEYRA_BENCH_MUTE plays everything in silence, for testing the app with someone nearby.
    let volume = if std::env::var_os("HEYRA_BENCH_MUTE").is_some() { 0.0 } else { 1.0 };
    let stream = match format {
        cpal::SampleFormat::F32 => build::<f32>(&device, config, channels, rate, volume, state),
        cpal::SampleFormat::I16 => build::<i16>(&device, config, channels, rate, volume, state),
        cpal::SampleFormat::I32 => build::<i32>(&device, config, channels, rate, volume, state),
        other => Err(format!("unsupported sample format {other}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, rate))
}

fn build<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    rate: u32,
    volume: f32,
    state: Arc<Mutex<State>>,
) -> Result<cpal::Stream, String> {
    device
        .build_output_stream(
            config,
            move |out: &mut [T], _: &_| {
                let mut s = state.lock().unwrap();
                for frame in out.chunks_mut(channels) {
                    let x = next(&mut s, rate) * volume;
                    for sample in frame {
                        *sample = T::from_sample(x);
                    }
                }
            },
            |e| eprintln!("sound: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
}

fn next(s: &mut State, rate: u32) -> f32 {
    let target = if s.playing { 1.0 } else { 0.0 };
    s.gain += (target - s.gain).clamp(-0.004, 0.004);
    let mut x = 0.0;
    if s.gain > 0.0 && s.clip_rate > 0 {
        let i = s.at as usize;
        if i < s.clip.len() {
            let (a, b) = (s.clip[i], s.clip.get(i + 1).copied().unwrap_or(0.0));
            let part = (s.at - i as f64) as f32;
            x = (a + (b - a) * part) * s.gain;
            // About 10 ms to follow the hand, so turning it doesn't crackle.
            s.bed_now += (s.bed_gain - s.bed_now) * 0.002;
            let (a, b) = (s.bed.get(i).copied().unwrap_or(0.0), s.bed.get(i + 1).copied().unwrap_or(0.0));
            x += (a + (b - a) * part) * s.bed_now * s.gain;
            s.at += s.clip_rate as f64 / rate as f64;
        } else {
            (s.playing, s.gain) = (false, 0.0);
        }
    }
    for (sound, at) in &mut s.cues {
        x += sound.get(*at).copied().unwrap_or(0.0);
        *at += 1;
    }
    s.cues.retain(|(sound, at)| *at < sound.len());
    x.clamp(-1.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plays_through_at_the_clips_own_speed_and_stops() {
        let mut s = State { clip: Arc::new(vec![0.5; 1600]), clip_rate: 16_000, playing: true, ..Default::default() };
        // A tenth of a second of clip is a tenth of a second at the speakers.
        for _ in 0..4_700 { next(&mut s, 48_000); }
        assert!(s.playing);
        for _ in 0..200 { next(&mut s, 48_000); }
        assert!(!s.playing);
    }

    #[test]
    fn the_bed_follows_its_gain_without_a_jump() {
        let ramp: Vec<f32> = (0..1600).map(|i| i as f32 / 8000.0).collect();
        let mut s = State { clip: Arc::new(vec![0.1; 1600]), bed: Arc::new(ramp), clip_rate: 16_000, playing: true, gain: 1.0, ..Default::default() };
        assert!((next(&mut s, 16_000) - 0.1).abs() < 1e-6);
        s.bed_gain = 2.0;
        let heard: Vec<f32> = (1..1590).map(|_| next(&mut s, 16_000)).collect();
        assert!(heard.windows(2).all(|w| (w[1] - w[0]).abs() < 0.002));
        assert!((heard[1588] - (0.1 + 2.0 * 1589.0 / 8000.0)).abs() < 0.02);
    }
}
