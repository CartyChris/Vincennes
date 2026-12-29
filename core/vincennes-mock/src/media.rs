//! Small, valid media files made from nothing, so Practice mode has something to show.

pub const CLIP: &[u8] = include_bytes!("../assets/clip.mp4");

pub fn hash(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

fn crc32(chunks: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for byte in chunks.iter().flat_map(|c| c.iter()) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    b << 16 | a
}

/// An RGB PNG with uncompressed deflate blocks.
pub fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((height * (width * 3 + 1)) as usize);
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            raw.extend(pixel(x, y));
        }
    }
    let mut z = vec![0x78, 0x01];
    let blocks = raw.chunks(65535).count();
    for (i, block) in raw.chunks(65535).enumerate() {
        let len = block.len() as u16;
        z.push(u8::from(i + 1 == blocks));
        z.extend(len.to_le_bytes());
        z.extend((!len).to_le_bytes());
        z.extend(block);
    }
    z.extend(adler32(&raw).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(data);
        out.extend(crc32(&[kind, data]).to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    chunk(b"IHDR", &header);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

/// A hill-and-sun picture whose colours come from the prompt.
pub fn picture(seed_text: &str, width: u32, height: u32) -> Vec<u8> {
    let seed = hash(seed_text);
    let tint = |shift: u32| ((seed >> shift) & 0x7f) as f32 + 90.0;
    let (r, g, b) = (tint(0), tint(8), tint(16));
    let (w, h) = (width as f32, height as f32);
    let (sun_x, sun_y) = (w * (0.2 + (seed % 60) as f32 / 100.0), h * 0.3);
    let phase = (seed % 628) as f32 / 100.0;
    png(width, height, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let ridge = |base: f32, waves: f32| h * (base + 0.08 * (x / w * waves + phase).sin());
        let light = if y > ridge(0.8, 5.0) {
            0.35
        } else if y > ridge(0.62, 8.0) {
            0.6
        } else if (x - sun_x).hypot(y - sun_y) < h * 0.12 {
            return [250, 236, 190];
        } else {
            1.25 - 0.5 * y / h
        };
        [r, g, b].map(|c| (c * light).min(255.0) as u8)
    })
}

/// 16-bit mono WAV. `notes` are (frequency, seconds).
pub fn wav(notes: &[(f32, f32)]) -> Vec<u8> {
    const RATE: f32 = 8000.0;
    let mut samples = Vec::new();
    for (freq, secs) in notes {
        let count = (secs * RATE) as usize;
        for i in 0..count {
            let t = i as f32 / RATE;
            let fade = (i.min(count - i) as f32 / 400.0).min(1.0);
            let value = (t * freq * std::f32::consts::TAU).sin() * 7000.0 * fade;
            samples.extend((value as i16).to_le_bytes());
        }
    }
    let mut out = b"RIFF".to_vec();
    out.extend((36 + samples.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]);
    out.extend((RATE as u32).to_le_bytes());
    out.extend((RATE as u32 * 2).to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend((samples.len() as u32).to_le_bytes());
    out.extend(samples);
    out
}

pub fn tune(prompt: &str) -> Vec<u8> {
    const SCALE: [f32; 5] = [261.6, 293.7, 329.6, 392.0, 440.0];
    let mut seed = hash(prompt);
    let notes: Vec<_> = (0..12)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (SCALE[(seed >> 16) as usize % 5], 0.25)
        })
        .collect();
    wav(&notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_match_known_values() {
        assert_eq!(crc32(&[b"123456789"]), 0xcbf4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
    }

    #[test]
    fn pictures_follow_the_prompt() {
        let a = picture("a red barn", 64, 48);
        assert!(a.starts_with(b"\x89PNG\r\n\x1a\n") && a.ends_with(b"IEND\xaeB`\x82"));
        assert_eq!(a, picture("a red barn", 64, 48));
        assert_ne!(a, picture("a blue lake", 64, 48));
    }

    #[test]
    fn wav_sizes_agree() {
        let w = wav(&[(440.0, 0.5)]);
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize, w.len() - 8);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize, w.len() - 44);
    }
}
