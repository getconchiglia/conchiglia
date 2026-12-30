//! Interface sounds, synthesized from scratch: small bells, wood and bubbles, in a small room.
//! There are no samples, so there is nothing to license.

use std::f32::consts::TAU;

pub const SAMPLE_RATE: u32 = 48_000;

/// In ascending order of importance: when several happen in the same frame,
/// only the last one is played.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Sound {
    Hover,
    /// A game turned up while loading. The step rises with the progress.
    Arrive(u8),
    /// The selection moved. Always the same, since it is heard all the time.
    Move,
    Click,
    Close,
    Open,
    Ready,
    Error,
    Play,
}

impl Sound {
    pub const STEPS: u8 = 10;
}

/// What a note is played with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Voice {
    /// A small bell, clear and round.
    Bell,
    /// A bar of wood, which is over at once.
    Wood,
    /// A bubble that bursts.
    Pop,
    /// Something soft that goes up through the air, an octave.
    Breath,
    /// Something heavy that lands on something soft.
    Bounce,
}

/// One note.
#[derive(Clone, Copy, Debug)]
pub struct Note {
    pub voice: Voice,
    /// MIDI number; 69 is the A at 440 Hz.
    pub pitch: f32,
    pub start: f32,
    /// Seconds until the note has faded.
    pub length: f32,
    pub gain: f32,
    /// -1 is left, 1 is right.
    pub pan: f32,
}

impl Note {
    pub const fn new(voice: Voice, pitch: f32, start: f32, length: f32, gain: f32) -> Self {
        Self {
            voice,
            pitch,
            start,
            length,
            gain,
            pan: 0.0,
        }
    }

    pub const fn pan(self, pan: f32) -> Self {
        Self { pan, ..self }
    }
}

/// Major pentatonic, so any two steps sound good together.
fn scale(step: u8) -> f32 {
    const DEGREES: [f32; 5] = [0.0, 2.0, 4.0, 7.0, 9.0];
    let step = usize::from(step.min(Sound::STEPS - 1));
    DEGREES[step % 5] + 12.0 * (step / 5) as f32
}

/// The notes of a sound, all from the scale of D, and how much of the room is heard.
fn score(sound: Sound) -> (Vec<Note>, f32) {
    use Voice::{Bell, Bounce, Pop, Wood};
    let note = Note::new;
    match sound {
        Sound::Hover => (vec![note(Wood, 86.0, 0.0, 0.04, 0.05)], 0.0),
        Sound::Arrive(step) => {
            let position = f32::from(step.min(Sound::STEPS - 1)) / f32::from(Sound::STEPS - 1);
            let arrived = note(Wood, 74.0 + scale(step), 0.0, 0.1, 0.06);
            (vec![arrived.pan(position - 0.5)], 0.15)
        }
        Sound::Move => (vec![note(Wood, 81.0, 0.0, 0.07, 0.2)], 0.04),
        Sound::Click => (
            vec![
                note(Wood, 81.0, 0.0, 0.08, 0.14),
                note(Bell, 86.0, 0.02, 0.26, 0.17),
            ],
            0.12,
        ),
        Sound::Open => (
            vec![
                note(Wood, 74.0, 0.0, 0.1, 0.12).pan(-0.3),
                note(Bell, 81.0, 0.045, 0.22, 0.13),
                note(Bell, 86.0, 0.09, 0.3, 0.14).pan(0.3),
            ],
            0.16,
        ),
        Sound::Close => (
            vec![
                note(Bell, 81.0, 0.0, 0.18, 0.12).pan(0.2),
                note(Bell, 74.0, 0.06, 0.26, 0.13).pan(-0.2),
            ],
            0.14,
        ),
        Sound::Ready => (
            vec![
                note(Bell, 78.0, 0.0, 0.5, 0.11).pan(-0.4),
                note(Bell, 81.0, 0.05, 0.5, 0.11),
                note(Bell, 86.0, 0.1, 0.6, 0.13).pan(0.4),
            ],
            0.22,
        ),
        Sound::Error => (
            vec![
                note(Bounce, 58.0, 0.0, 0.13, 0.26),
                note(Bounce, 54.0, 0.12, 0.2, 0.26),
            ],
            0.06,
        ),
        // The shell opens, and the pearl falls back in.
        Sound::Play => (
            vec![
                note(Pop, 81.0, 0.0, 0.07, 0.2),
                note(Bell, 78.0, 0.05, 0.3, 0.13).pan(-0.4),
                note(Bell, 81.0, 0.13, 0.3, 0.13).pan(0.3),
                note(Bell, 83.0, 0.21, 0.3, 0.13).pan(-0.2),
                note(Bell, 88.0, 0.29, 0.36, 0.14).pan(0.4),
                note(Bell, 86.0, 0.45, 0.8, 0.16),
                note(Wood, 74.0, 0.45, 0.5, 0.1).pan(-0.5),
                note(Wood, 69.0, 0.45, 0.5, 0.1).pan(0.5),
            ],
            0.25,
        ),
    }
}

/// Interleaved stereo samples at [`SAMPLE_RATE`].
pub fn render(sound: Sound) -> Vec<f32> {
    let (notes, room) = score(sound);
    mix(&notes, room)
}

/// Plays notes in a room, of which `room` tells how much is heard, from 0 to 1. The samples are
/// interleaved, for two sides, at [`SAMPLE_RATE`].
pub fn mix(notes: &[Note], room: f32) -> Vec<f32> {
    let rate = SAMPLE_RATE as f32;
    let end = notes.iter().map(|n| n.start + n.length).fold(0.0, f32::max);
    let frames = ((end + 0.04 + room) * rate) as usize;
    let mut out = vec![[0.0f32; 2]; frames];
    for note in notes {
        play(note, &mut out);
    }
    if room > 0.0 {
        let walls = echo(&out);
        for (frame, wall) in out.iter_mut().zip(walls) {
            for (sample, wall) in frame.iter_mut().zip(wall) {
                *sample += wall * room;
            }
        }
    }

    // A short fade guarantees the sound ends in silence, without a pop.
    let fade = ((0.02 + room / 2.0) * rate) as usize;
    for (i, frame) in out.iter_mut().rev().take(fade).enumerate() {
        *frame = frame.map(|s| s * i as f32 / fade as f32);
    }
    // Rounds off peaks instead of clipping them.
    out.into_iter().flatten().map(f32::tanh).collect()
}

/// What a small room answers: loops of unrelated lengths, each duller every time around, then
/// two that blur them.
fn echo(sound: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut answer = vec![[0.0f32; 2]; sound.len()];
    for side in 0..2 {
        // The two sides hear the walls at slightly different times.
        let apart = side * 23;
        for length in [1687, 1931, 2053, 2251] {
            let length = length + apart;
            let mut line = vec![0.0f32; length];
            let mut dull = 0.0f32;
            for (i, frame) in sound.iter().enumerate() {
                let back = line[i % length];
                dull += (back - dull) * 0.55;
                line[i % length] = (frame[0] + frame[1]) / 2.0 + dull * 0.74;
                answer[i][side] += back / 4.0;
            }
        }
        for length in [347, 113] {
            let length = length + apart;
            let mut line = vec![0.0f32; length];
            for (i, frame) in answer.iter_mut().enumerate() {
                let back = line[i % length];
                let inside = frame[side] + back * 0.5;
                line[i % length] = inside;
                frame[side] = back - inside * 0.5;
            }
        }
    }
    answer
}

/// Adds a note to what is already there.
fn play(note: &Note, out: &mut [[f32; 2]]) {
    let rate = SAMPLE_RATE as f32;
    let first = (note.start * rate) as usize;
    let count = (note.length * rate) as usize;
    let base = 440.0 * 2f32.powf((note.pitch - 69.0) / 12.0);
    let angle = (note.pan.clamp(-1.0, 1.0) + 1.0) * TAU / 8.0;
    let sides = [angle.cos(), angle.sin()];
    // What the sound is made of: how many times higher, how loud, and how soon it is gone.
    let parts: &[(f32, f32, f32)] = match note.voice {
        Voice::Bell => &[(1.0, 1.0, 5.0), (2.0, 0.16, 8.0), (4.0, 0.14, 18.0)],
        Voice::Wood => &[(1.0, 1.0, 7.0), (3.93, 0.28, 22.0)],
        Voice::Pop | Voice::Breath => &[(1.0, 1.0, 0.0)],
        // The speakers of a console do not play what is low, so the rest has to tell.
        Voice::Bounce => &[(1.0, 1.0, 5.0), (2.0, 0.45, 7.0), (3.0, 0.2, 10.0)],
    };
    let mut phases = [0.0f32; 3];
    for (i, frame) in out.iter_mut().skip(first).take(count).enumerate() {
        let time = i as f32 / rate;
        let life = i as f32 / count as f32;
        // In semitones.
        let bend = match note.voice {
            Voice::Bell | Voice::Wood => 0.0,
            Voice::Pop => -14.0 * (1.0 - life).powi(2),
            Voice::Breath => 12.0 * life * (2.0 - life),
            Voice::Bounce => 9.0 * (-time / 0.012).exp(),
        };
        let frequency = base * 2f32.powf(bend / 12.0);
        let (attack, body) = match note.voice {
            Voice::Bell => (0.003, 1.0 - life),
            Voice::Wood => (0.0015, 1.0 - life),
            Voice::Bounce => (0.004, 1.0 - life),
            Voice::Pop => (0.004, (1.0 - life).sqrt()),
            Voice::Breath => (0.0, (life * TAU / 2.0).sin().powi(2)),
        };
        let start = if time < attack {
            0.5 - 0.5 * (time / attack * TAU / 2.0).cos()
        } else {
            1.0
        };
        let mut wave = 0.0;
        for (phase, (higher, loud, fades)) in phases.iter_mut().zip(parts) {
            // What cannot be heard would come back as something else.
            if frequency * higher < rate / 5.0 {
                *phase = (*phase + frequency * higher / rate).fract();
                wave += loud * (-fades * life).exp() * (TAU * *phase).sin();
            }
        }
        for (sample, side) in frame.iter_mut().zip(sides) {
            *sample += wave * start * body * note.gain * side;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Sound> {
        let steps = (0..Sound::STEPS).map(Sound::Arrive);
        [
            Sound::Hover,
            Sound::Move,
            Sound::Click,
            Sound::Close,
            Sound::Open,
            Sound::Ready,
            Sound::Error,
            Sound::Play,
        ]
        .into_iter()
        .chain(steps)
        .collect()
    }

    #[test]
    fn sounds_are_clean() {
        for sound in all() {
            let samples = render(sound);
            let peak = samples.iter().fold(0.0f32, |p, s| p.max(s.abs()));
            assert!(samples.iter().all(|s| s.is_finite()), "{sound:?}");
            assert!((0.01..0.8).contains(&peak), "{sound:?} peaks at {peak}");
            assert!(samples[0].abs() < 0.001, "{sound:?} starts with a pop");
            assert!(samples[samples.len() - 1].abs() < 0.001, "{sound:?}");
            // Largest jump between neighbors: a click would stand out.
            let (frames, _) = samples.as_chunks::<2>();
            let jump = frames
                .iter()
                .zip(&frames[1..])
                .map(|(a, b)| (a[0] - b[0]).abs())
                .fold(0.0, f32::max);
            assert!(jump < 0.25, "{sound:?} jumps by {jump}");
        }
    }

    #[test]
    fn frequent_sounds_are_short_and_quiet() {
        let peak = |s| render(s).iter().fold(0.0f32, |p, x| p.max(x.abs()));
        assert!(peak(Sound::Hover) < peak(Sound::Move) / 2.0);
        assert!(peak(Sound::Arrive(0)) < peak(Sound::Move) / 2.0);
        let seconds = render(Sound::Move).len() as f32 / 2.0 / SAMPLE_RATE as f32;
        assert!(seconds < 0.5);
    }
}
