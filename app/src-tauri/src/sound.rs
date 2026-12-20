//! Short sounds for the popups, synthesized in memory (no audio files).
//!
//! The audio never sleeps: while popup sounds are on, one small thread keeps a waveOut stream open and feeds it
//! silence in 23 ms blocks, so Windows never puts the audio device (Bluetooth / USB headsets) to sleep and a sound
//! can start right away. Sounds are mixed into that stream, so they never cut each other off. Turning popup sounds
//! off in Settings closes the stream (then the device may sleep). Costs a little CPU, no extra RAM to speak of.
//!
//! - DPI: two quick notes; the higher the stage, the higher the pitch
//! - polling / preset / info: one soft tick
//! - charging starts: three rising notes
//! - charging stops (lifted off the dock): three falling notes
//! - battery full: a bright four-note chime
//! - battery low / charge reminder: two falling notes

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader, waveOutWrite, CALLBACK_EVENT,
    HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM, WAVE_MAPPER, WHDR_DONE,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::osd::{Kind, Meter, Msg};

static ENABLED: AtomicBool = AtomicBool::new(true);
/// Popup sound volume in percent (0..=100); the keep-awake hiss is not scaled.
static VOLUME: AtomicU8 = AtomicU8::new(100);

const RATE: u32 = 22_050;
/// Samples per block (~23 ms) and blocks in flight (~93 ms of buffer): small delay, no gaps.
const BLOCK: usize = 512;
const BLOCKS: usize = 4;
/// While nothing plays, reopen the stream now and then, so it follows a newly connected default audio device.
const REOPEN_IDLE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Key {
    Dpi(u8),
    Info,
    Charge,
    Uncharge,
    Full,
    Low,
}

impl Key {
    /// DPI / info ticks replace each other (fast clicking doesn't pile up); battery sounds always play out.
    fn is_tick(self) -> bool {
        matches!(self, Key::Dpi(_) | Key::Info)
    }
}

fn key_for(msg: &Msg) -> Option<Key> {
    Some(match (msg.kind, msg.meter) {
        (Kind::Dpi, Meter::Stages(s, _)) => Key::Dpi(s.clamp(1, 8)),
        (Kind::Dpi, _) => Key::Dpi(3),
        (Kind::Info, _) => Key::Info,
        (Kind::Charge, _) => Key::Charge,
        (Kind::Uncharge, _) => Key::Uncharge,
        (Kind::Full, _) => Key::Full,
        (Kind::Warn, _) => Key::Low,
        (Kind::Link(_), _) => return None, // Windows already plays its plug in / out sound
    })
}

enum Cmd {
    Play(Key),
    Power(bool),
}

static QUEUE: OnceLock<Mutex<Sender<Cmd>>> = OnceLock::new();

fn send(c: Cmd) {
    let tx = QUEUE.get_or_init(|| {
        let (tx, rx) = channel::<Cmd>();
        let _ = std::thread::Builder::new().name("sound".into()).spawn(move || run(rx));
        Mutex::new(tx)
    });
    let _ = tx.lock().unwrap().send(c);
}

/// At app start: open the stream right away when popup sounds are on.
pub fn start(enabled: bool) {
    set_enabled(enabled);
}

/// Popup sounds on/off (Settings): on keeps the audio awake, off lets it sleep.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    send(Cmd::Power(on));
}

/// Popup sound volume, 0..=100 % (Settings slider). Takes effect on the next block, also for sounds playing now.
pub fn set_volume(pct: u8) {
    VOLUME.store(pct.min(100), Ordering::Relaxed);
}

/// One sample sound (DPI stage 3), so the user hears the new volume. Nothing when popup sounds are off.
pub fn play_sample() {
    if ENABLED.load(Ordering::Relaxed) {
        send(Cmd::Play(Key::Dpi(3)));
    }
}

pub fn play_for(msg: &Msg) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    if let Some(k) = key_for(msg) {
        send(Cmd::Play(k));
    }
}

// ---------------------------------------------------------------- the stream

/// An open waveOut stream with its blocks.
struct Out {
    hwo: HWAVEOUT,
    event: HANDLE,
    hdrs: Vec<Box<WAVEHDR>>,
    bufs: Vec<Vec<i16>>,
    opened: Instant,
}

impl Out {
    fn open() -> Option<Out> {
        unsafe {
            let event = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            if event.is_null() {
                return None;
            }
            let fmt = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * 2,
                nBlockAlign: 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let mut hwo: HWAVEOUT = std::ptr::null_mut();
            if waveOutOpen(&mut hwo, WAVE_MAPPER, &fmt, event as usize, 0, CALLBACK_EVENT) != 0 {
                CloseHandle(event);
                return None;
            }
            let mut out = Out { hwo, event, hdrs: Vec::new(), bufs: vec![vec![0i16; BLOCK]; BLOCKS], opened: Instant::now() };
            for i in 0..BLOCKS {
                let mut h: Box<WAVEHDR> = Box::new(std::mem::zeroed());
                h.lpData = out.bufs[i].as_mut_ptr() as *mut u8;
                h.dwBufferLength = (BLOCK * 2) as u32;
                waveOutPrepareHeader(hwo, &mut *h, std::mem::size_of::<WAVEHDR>() as u32);
                out.hdrs.push(h);
            }
            // start with silence in every block
            for h in out.hdrs.iter_mut() {
                if waveOutWrite(hwo, &mut **h, std::mem::size_of::<WAVEHDR>() as u32) != 0 {
                    return None; // Drop closes it
                }
            }
            Some(out)
        }
    }

    /// Refill every finished block with the next slice of the mix. False when the device went away.
    fn feed(&mut self, voices: &mut Vec<Voice>) -> bool {
        for i in 0..BLOCKS {
            if self.hdrs[i].dwFlags & WHDR_DONE == 0 {
                continue;
            }
            mix(voices, &mut self.bufs[i], VOLUME.load(Ordering::Relaxed));
            let h = &mut *self.hdrs[i];
            if unsafe { waveOutWrite(self.hwo, h, std::mem::size_of::<WAVEHDR>() as u32) } != 0 {
                return false;
            }
        }
        true
    }

    fn wait(&self, ms: u32) {
        unsafe {
            WaitForSingleObject(self.event, ms);
        }
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        unsafe {
            waveOutReset(self.hwo);
            for h in self.hdrs.iter_mut() {
                waveOutUnprepareHeader(self.hwo, &mut **h, std::mem::size_of::<WAVEHDR>() as u32);
            }
            waveOutClose(self.hwo);
            CloseHandle(self.event);
        }
    }
}

struct Voice {
    key: Key,
    pcm: Arc<Vec<i16>>,
    pos: usize,
}

/// Add up what is playing into one block, dropping finished sounds. Under it runs a constant, inaudible hiss
/// (a few steps out of 32767, about -80 dB): many audio devices power themselves down after a moment of pure
/// digital silence and then swallow the start of the next sound; this keeps them awake. `vol` (0..=100 %) scales
/// the sounds only, so the hiss stays the same at any volume.
fn mix(voices: &mut Vec<Voice>, buf: &mut [i16], vol: u8) {
    let vol = vol.min(100) as i32;
    static SEED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x1234_5678);
    let mut seed = SEED.load(Ordering::Relaxed);
    for (j, o) in buf.iter_mut().enumerate() {
        // xorshift noise in -3..=3
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let hiss = (seed % 7) as i32 - 3;
        let mut sum = 0i32;
        for v in voices.iter() {
            if let Some(&s) = v.pcm.get(v.pos + j) {
                sum += s as i32;
            }
        }
        let sum = sum * vol / 100 + hiss;
        *o = sum.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    }
    SEED.store(seed, Ordering::Relaxed);
    for v in voices.iter_mut() {
        v.pos += buf.len();
    }
    voices.retain(|v| v.pos < v.pcm.len());
}

fn run(rx: Receiver<Cmd>) {
    let mut cache: HashMap<Key, Arc<Vec<i16>>> = HashMap::new();
    let mut voices: Vec<Voice> = Vec::new();
    let mut out: Option<Out> = None;
    let mut want = false;
    let mut retry_at = Instant::now();
    loop {
        // take commands: block while closed, otherwise just look
        let next = if out.is_some() {
            match rx.try_recv() {
                Ok(c) => Some(c),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(_) => return,
            }
        } else {
            let wait = if want { Duration::from_millis(1000) } else { Duration::from_secs(3600) };
            match rx.recv_timeout(wait) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            }
        };
        match next {
            Some(Cmd::Power(on)) => {
                want = on;
                if !on {
                    out = None; // closes the stream: the device may sleep now
                    voices.clear();
                }
            }
            Some(Cmd::Play(k)) if want => {
                if k.is_tick() {
                    voices.retain(|v| !v.key.is_tick());
                }
                let pcm = cache.entry(k).or_insert_with(|| Arc::new(build(k))).clone();
                voices.push(Voice { key: k, pcm, pos: 0 });
            }
            Some(Cmd::Play(_)) => {}
            None => {}
        }
        if !want {
            continue;
        }
        if out.is_none() && Instant::now() >= retry_at {
            out = Out::open();
            if out.is_none() {
                retry_at = Instant::now() + Duration::from_secs(2); // no audio device right now: try again later
            }
        }
        let Some(o) = out.as_mut() else { continue };
        if !o.feed(&mut voices) {
            out = None; // device removed / changed: reopen on the next round
            continue;
        }
        if voices.is_empty() && o.opened.elapsed() >= REOPEN_IDLE {
            out = None; // quietly reopen to follow the current default device
            continue;
        }
        o.wait(30);
    }
}

// ---------------------------------------------------------------- the sounds

/// A note: frequency (Hz), start (s), length (s), loudness (0..1).
struct Note(f32, f32, f32, f32);

fn build(key: Key) -> Vec<i16> {
    let semi = |base: f32, n: f32| base * 2f32.powf(n / 12.0);
    let notes: Vec<Note> = match key {
        Key::Dpi(stage) => {
            // stage 1 = A5, each stage two semitones up
            let f = semi(880.0, (stage as f32 - 1.0) * 2.0);
            vec![Note(f * 0.75, 0.0, 0.08, 0.5), Note(f, 0.06, 0.14, 0.6)]
        }
        Key::Info => vec![Note(1320.0, 0.0, 0.11, 0.45)],
        Key::Charge => vec![Note(523.25, 0.0, 0.14, 0.5), Note(659.25, 0.09, 0.14, 0.55), Note(783.99, 0.18, 0.32, 0.6)],
        Key::Uncharge => vec![Note(783.99, 0.0, 0.13, 0.5), Note(659.25, 0.09, 0.13, 0.5), Note(523.25, 0.18, 0.3, 0.5)],
        Key::Full => vec![
            Note(783.99, 0.0, 0.18, 0.45),
            Note(987.77, 0.1, 0.18, 0.5),
            Note(1174.66, 0.2, 0.18, 0.55),
            Note(1567.98, 0.3, 0.55, 0.6),
        ],
        Key::Low => vec![Note(659.25, 0.0, 0.2, 0.55), Note(493.88, 0.18, 0.38, 0.55)],
    };
    let len = notes.iter().map(|n| n.1 + n.2).fold(0.0, f32::max) + 0.03;
    let count = (len * RATE as f32) as usize;
    let mut buf = vec![0f32; count];
    for Note(f, start, dur, gain) in &notes {
        let s0 = (start * RATE as f32) as usize;
        let n = (dur * RATE as f32) as usize;
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            // soft bell: fast attack, exponential decay, a touch of the octave for sparkle
            let env = (t / 0.004).min(1.0) * (-t * 5.0 / dur).exp() * (1.0 - (i as f32 / n as f32).powi(8));
            let v = (TAU * f * t).sin() + 0.25 * (TAU * 2.0 * f * t).sin() + 0.08 * (TAU * 3.0 * f * t).sin();
            if let Some(o) = buf.get_mut(s0 + i) {
                *o += v * env * gain;
            }
        }
    }
    // normalize to one modest level, so every sound is equally loud and a few can overlap without clipping
    let peak = buf.iter().fold(0f32, |m, v| m.max(v.abs())).max(1e-6);
    buf.iter().map(|v| (v / peak * 0.32 * i16::MAX as f32) as i16).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_short_and_audible() {
        for k in [Key::Dpi(1), Key::Dpi(6), Key::Info, Key::Charge, Key::Uncharge, Key::Full, Key::Low] {
            let pcm = build(k);
            assert!(pcm.len() < RATE as usize, "{k:?} longer than 1 s");
            assert!(pcm.iter().any(|&s| s.unsigned_abs() > 5000), "{k:?} too quiet");
        }
    }

    #[test]
    fn mixer_plays_out_and_ticks_replace_each_other() {
        let mut voices = vec![Voice { key: Key::Full, pcm: Arc::new(vec![1000; 600]), pos: 0 }];
        let mut buf = vec![0i16; BLOCK];
        mix(&mut voices, &mut buf, 100);
        assert!(buf.iter().all(|&s| (997..=1003).contains(&s))); // the sound plus the tiny keep-awake hiss
        mix(&mut voices, &mut buf, 100);
        assert!(voices.is_empty() && buf[87] > 990 && buf[88].abs() <= 3); // 88 samples left, then only the hiss
        // "silence" is never all zeros (that is what lets devices doze off), but stays inaudible
        mix(&mut voices, &mut buf, 100);
        assert!(buf.iter().any(|&s| s != 0) && buf.iter().all(|&s| s.abs() <= 3));
        assert!(Key::Dpi(2).is_tick() && !Key::Charge.is_tick());
    }

    #[test]
    fn volume_scales_sounds_but_not_the_hiss() {
        let mut buf = vec![0i16; BLOCK];
        let mut voices = vec![Voice { key: Key::Full, pcm: Arc::new(vec![1000; BLOCK]), pos: 0 }];
        mix(&mut voices, &mut buf, 25);
        assert!(buf.iter().all(|&s| (247..=253).contains(&s))); // a quarter of the sound, hiss unchanged
        let mut voices = vec![Voice { key: Key::Full, pcm: Arc::new(vec![1000; BLOCK]), pos: 0 }];
        mix(&mut voices, &mut buf, 0);
        assert!(buf.iter().any(|&s| s != 0) && buf.iter().all(|&s| s.abs() <= 3)); // muted: only the keep-awake hiss
        let mut voices = vec![Voice { key: Key::Full, pcm: Arc::new(vec![1000; BLOCK]), pos: 0 }];
        mix(&mut voices, &mut buf, 250); // out of range counts as 100 %
        assert!(buf.iter().all(|&s| (997..=1003).contains(&s)));
    }
}
