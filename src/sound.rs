//! The tap sound. Every sound is read into memory once, and played on rodio's mixer from a
//! thread of its own, so a slow audio device never holds up the pointer.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};

use rodio::buffer::SamplesBuffer;
use rodio::{CpalError, CpalErrorKind, Decoder, DeviceSinkBuilder, MixerDeviceSink, Source};

use crate::hands;
use crate::settings::TAP_SOUNDS;

enum Job {
    Load(String),
    Volume(f32),
    Play,
    Preview(String),
    Reset,
}

pub struct Sound {
    jobs: std::sync::Mutex<Option<Sender<Job>>>,
}

impl Default for Sound {
    fn default() -> Self {
        Self::new()
    }
}

impl Sound {
    /// Starts without a device; `start` opens it.
    pub fn new() -> Sound {
        Sound { jobs: std::sync::Mutex::new(None) }
    }

    pub fn start(&self, choice: &str, volume: f32) {
        let (tx, rx) = channel::<Job>();
        let choice = choice.to_string();
        let mut volume = volume;
        std::thread::Builder::new()
            .name("waypointer sound".into())
            .spawn(move || {
                let sounds = load_all();
                let mut current = choice;
                let mut sink: Option<MixerDeviceSink> = None;
                let lost = Arc::new(AtomicBool::new(false));
                for job in rx {
                    let name = match job {
                        Job::Load(name) => {
                            current = name;
                            continue;
                        }
                        Job::Volume(v) => {
                            volume = v;
                            continue;
                        }
                        Job::Reset => {
                            sink = None;
                            continue;
                        }
                        Job::Play => current.clone(),
                        Job::Preview(name) => name,
                    };
                    if lost.swap(false, Ordering::Relaxed) {
                        sink = None;
                    }
                    if sink.is_none() {
                        sink = open(&lost);
                    }
                    if volume <= 0.0 {
                        continue;
                    }
                    if let (Some(sink), Some(buffer)) = (&sink, sounds.get(&name)) {
                        sink.mixer().add(buffer.clone().amplify(volume));
                    }
                }
            })
            .ok();
        *self.jobs.lock().unwrap() = Some(tx);
    }

    fn send(&self, job: Job) {
        if let Some(tx) = self.jobs.lock().unwrap().as_ref() {
            let _ = tx.send(job);
        }
    }

    pub fn load(&self, name: &str) {
        self.send(Job::Load(name.to_string()));
    }

    pub fn set_volume(&self, volume: f32) {
        self.send(Job::Volume(volume));
    }

    /// Lets go of the audio device. The next sound opens it again.
    pub fn reset(&self) {
        self.send(Job::Reset);
    }

    pub fn play(&self) {
        self.send(Job::Play);
    }

    pub fn preview(&self, name: &str) {
        self.send(Job::Preview(name.to_string()));
    }
}

/// Opens the audio device. `lost` tells when it stopped for good and has to be opened again.
fn open(lost: &Arc<AtomicBool>) -> Option<MixerDeviceSink> {
    let lost = lost.clone();
    let on_error = move |e: CpalError| {
        eprintln!("waypointer: audio: {e}");
        if is_lost(e.kind()) {
            lost.store(true, Ordering::Relaxed);
        }
    };
    let mut sink = DeviceSinkBuilder::from_default_device()
        .and_then(|device| device.with_error_callback(on_error).open_stream())
        .or_else(|_| DeviceSinkBuilder::open_default_sink())
        .map_err(|e| eprintln!("waypointer: no audio device: {e}"))
        .ok()?;
    sink.log_on_drop(false);
    Some(sink)
}

/// Whether the sound is gone after this error. It goes on by itself after the others.
fn is_lost(error: CpalErrorKind) -> bool {
    !matches!(error, CpalErrorKind::Xrun | CpalErrorKind::RealtimeDenied | CpalErrorKind::DeviceChanged)
}

fn load_all() -> HashMap<String, SamplesBuffer> {
    let mut out = HashMap::new();
    for (name, _) in TAP_SOUNDS {
        let Some(path) = hands::data_file(&format!("sounds/tap_{name}.wav")) else { continue };
        let Ok(file) = std::fs::File::open(&path) else { continue };
        let Ok(decoder) = Decoder::try_from(file) else { continue };
        let channels = decoder.channels();
        let rate = decoder.sample_rate();
        let samples: Vec<_> = decoder.collect();
        out.insert(name.to_string(), SamplesBuffer::new(channels, rate, samples));
    }
    out
}
