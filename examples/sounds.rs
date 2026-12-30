//! Writes every interface sound, one after the other, to a WAV file:
//! `cargo run --example sounds -- sounds.wav`

use conchiglia::sound::{SAMPLE_RATE, Sound, render};

fn main() -> std::io::Result<()> {
    let path = std::env::args_os().nth(1).expect("usage: sounds FILE.wav");
    let mut tour = vec![(Sound::Hover, 0.3); 3];
    tour.extend((0..8).map(|_| (Sound::Move, 0.14)));
    tour.extend([(Sound::Click, 0.7), (Sound::Click, 0.9)]);
    tour.extend([(Sound::Open, 0.9), (Sound::Close, 1.0)]);
    tour.extend((0..Sound::STEPS).map(|i| (Sound::Arrive(i), 0.09)));
    tour.extend([(Sound::Ready, 1.4), (Sound::Error, 1.0), (Sound::Play, 1.8)]);

    let mut mix = Vec::new();
    let mut start = 0;
    for (sound, pause) in tour {
        let samples = render(sound);
        mix.resize(mix.len().max(start + samples.len()), 0.0f32);
        for (out, sample) in mix[start..].iter_mut().zip(samples) {
            *out += sample;
        }
        start += (pause * SAMPLE_RATE as f32) as usize * 2;
    }

    let data: Vec<u8> = mix
        .iter()
        .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
        .collect();
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + data.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes()); // PCM
    wav.extend(2u16.to_le_bytes()); // channels
    wav.extend(SAMPLE_RATE.to_le_bytes());
    wav.extend((SAMPLE_RATE * 4).to_le_bytes());
    wav.extend(4u16.to_le_bytes()); // bytes per frame
    wav.extend(16u16.to_le_bytes()); // bits per sample
    wav.extend(b"data");
    wav.extend((data.len() as u32).to_le_bytes());
    wav.extend(data);
    std::fs::write(path, wav)
}
