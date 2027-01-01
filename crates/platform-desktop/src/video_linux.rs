//! Videos with an encoder that is part of the app, as Linux has none that is always there.

use app_shell::{VideoPlan, VideoWriter};
use openh264::OpenH264API;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, Profile,
    RateControlMode, VuiConfig,
};
use openh264::formats::YUVSlices;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};

/// Units of time for each picture.
const TICKS: u32 = 512;
const KEY_PICTURES: u32 = 60;
/// Kinds of parts that an H.264 stream is made of.
const IDR: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;

pub fn create(plan: &VideoPlan) -> Result<Box<dyn VideoWriter>, String> {
    let config = EncoderConfig::new()
        .bitrate(BitRate::from_bps(plan.bits_per_second))
        .max_frame_rate(FrameRate::from_hz(plan.rate as f32))
        .rate_control_mode(RateControlMode::Bitrate)
        .skip_frames(false)
        .profile(Profile::High)
        .complexity(Complexity::High)
        .intra_frame_period(IntraFramePeriod::from_num_frames(KEY_PICTURES))
        .vui(VuiConfig::bt709());
    let encoder = Encoder::with_api_config(OpenH264API::from_source(), config)
        .map_err(|e| format!("could not start the encoder: {e}"))?;
    let file = File::create(&plan.path).map_err(|e| e.to_string())?;
    let mut writer = Writer {
        encoder,
        colors: Vec::new(),
        plan: plan.clone(),
        file: BufWriter::new(file),
        sps: Vec::new(),
        pps: Vec::new(),
        sizes: Vec::new(),
        keys: Vec::new(),
    };
    writer.begin().map_err(|e| e.to_string())?;
    Ok(Box::new(writer))
}

struct Writer {
    encoder: Encoder,
    /// Both colours of one picture, one after the other.
    colors: Vec<u8>,
    plan: VideoPlan,
    file: BufWriter<File>,
    sps: Vec<u8>,
    pps: Vec<u8>,
    /// Bytes of each picture.
    sizes: Vec<u32>,
    /// Numbers of the pictures that do not need others, from 1.
    keys: Vec<u32>,
}

/// Comes before the box with all of the pictures.
fn file_type() -> Vec<u8> {
    atom(b"ftyp", |out| {
        out.extend(b"isom");
        number(out, 0x200);
        out.extend(b"isomiso2avc1mp41");
    })
}

impl Writer {
    fn begin(&mut self) -> std::io::Result<()> {
        self.file.write_all(&file_type())?;
        // The size follows at the end. It may not fit into the usual place.
        self.file.write_all(&[0, 0, 0, 1])?;
        self.file.write_all(b"mdat")?;
        self.file.write_all(&[0; 8])
    }

    fn end(&mut self) -> std::io::Result<()> {
        let start = file_type().len() as u64;
        let size = 16 + self.sizes.iter().map(|size| *size as u64).sum::<u64>();
        let movie = self.movie(start + 16);
        self.file.write_all(&movie)?;
        self.file.seek(SeekFrom::Start(start + 8))?;
        self.file.write_all(&size.to_be_bytes())?;
        self.file.flush()?;
        self.file.get_ref().sync_all()
    }

    /// Everything about the pictures, which begin at `start` in the file.
    fn movie(&self, start: u64) -> Vec<u8> {
        let (width, height) = (self.plan.width, self.plan.height);
        let second = self.plan.rate * TICKS;
        let count = self.sizes.len() as u32;
        let length = count * TICKS;
        let matrix = |out: &mut Vec<u8>| {
            for value in [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
                number(out, value);
            }
        };
        atom(b"moov", |out| {
            part(out, b"mvhd", |out| {
                numbers(out, &[0, 0, 0, second, length, 0x10000]);
                out.extend([1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                matrix(out);
                numbers(out, &[0, 0, 0, 0, 0, 0, 2]);
            });
            part(out, b"trak", |out| {
                part(out, b"tkhd", |out| {
                    // Shown, and part of the video.
                    numbers(out, &[3, 0, 0, 1, 0, length, 0, 0, 0, 0]);
                    matrix(out);
                    numbers(out, &[width << 16, height << 16]);
                });
                part(out, b"mdia", |out| {
                    part(out, b"mdhd", |out| {
                        // No particular language.
                        numbers(out, &[0, 0, 0, second, length, 0x55C4_0000]);
                    });
                    part(out, b"hdlr", |out| {
                        numbers(out, &[0, 0]);
                        out.extend(b"vide");
                        numbers(out, &[0, 0, 0]);
                        out.extend(b"Video\0");
                    });
                    part(out, b"minf", |out| {
                        part(out, b"vmhd", |out| numbers(out, &[1, 0, 0]));
                        part(out, b"dinf", |out| {
                            part(out, b"dref", |out| {
                                numbers(out, &[0, 1]);
                                // In this file.
                                part(out, b"url ", |out| number(out, 1));
                            });
                        });
                        part(out, b"stbl", |out| self.table(out, start));
                    });
                });
            });
        })
    }

    fn table(&self, out: &mut Vec<u8>, start: u64) {
        let count = self.sizes.len() as u32;
        part(out, b"stsd", |out| {
            numbers(out, &[0, 1]);
            part(out, b"avc1", |out| self.format(out));
        });
        part(out, b"stts", |out| numbers(out, &[0, 1, count, TICKS]));
        part(out, b"stss", |out| {
            numbers(out, &[0, self.keys.len() as u32]);
            numbers(out, &self.keys);
        });
        // All of them are in one piece.
        part(out, b"stsc", |out| numbers(out, &[0, 1, 1, count, 1]));
        part(out, b"stsz", |out| {
            numbers(out, &[0, 0, count]);
            numbers(out, &self.sizes);
        });
        part(out, b"stco", |out| numbers(out, &[0, 1, start as u32]));
    }

    fn format(&self, out: &mut Vec<u8>) {
        out.extend([0, 0, 0, 0, 0, 0, 0, 1]);
        numbers(out, &[0; 4]);
        number(out, self.plan.width << 16 | self.plan.height);
        // 72 dpi, and one picture at a time.
        numbers(out, &[0x48_0000, 0x48_0000, 0]);
        out.extend([0, 1]);
        out.extend([0; 32]);
        out.extend([0, 24, 0xFF, 0xFF]);
        part(out, b"avcC", |out| {
            let (sps, pps) = (&self.sps, &self.pps);
            out.extend([1, sps[1], sps[2], sps[3], 0xFF, 0xE1]);
            out.extend((sps.len() as u16).to_be_bytes());
            out.extend(sps);
            out.push(1);
            out.extend((pps.len() as u16).to_be_bytes());
            out.extend(pps);
            if sps[1] >= 100 {
                // Colours at half the size, and 8 bits for everything.
                out.extend([0xFD, 0xF8, 0xF8, 0]);
            }
        });
        part(out, b"colr", |out| {
            out.extend(b"nclx");
            // BT.709, with the range that is usual for videos.
            out.extend([0, 1, 0, 1, 0, 1, 0]);
        });
    }
}

fn number(out: &mut Vec<u8>, value: u32) {
    out.extend(value.to_be_bytes());
}

fn numbers(out: &mut Vec<u8>, values: &[u32]) {
    values.iter().for_each(|value| number(out, *value));
}

/// A box of an MP4 file: its size, its name, and whatever `fill` adds.
fn atom(name: &[u8; 4], fill: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::new();
    part(&mut out, name, fill);
    out
}

fn part(out: &mut Vec<u8>, name: &[u8; 4], fill: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    number(out, 0);
    out.extend(name);
    fill(out);
    let size = (out.len() - start) as u32;
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

/// Without the zeros and the one in front of it.
fn without_start(unit: &[u8]) -> &[u8] {
    let one = unit.iter().position(|byte| *byte != 0).unwrap_or(0);
    &unit[(one + 1).min(unit.len())..]
}

impl VideoWriter for Writer {
    fn picture(&mut self, nv12: &[u8]) -> Result<(), String> {
        let (width, height) = (self.plan.width as usize, self.plan.height as usize);
        let (light, colors) = nv12.split_at(width * height);
        self.colors.clear();
        let pairs = colors.as_chunks::<2>().0;
        self.colors.extend(pairs.iter().map(|pair| pair[0]));
        self.colors.extend(pairs.iter().map(|pair| pair[1]));
        let (blue, red) = self.colors.split_at(pairs.len());
        let strides = (width, width / 2, width / 2);
        let source = YUVSlices::new((light, blue, red), (width, height), strides);
        let stream = self.encoder.encode(&source).map_err(|e| e.to_string())?;
        if matches!(stream.frame_type(), FrameType::Invalid | FrameType::Skip) {
            return Err("the encoder left out a picture".into());
        }
        let mut size = 0;
        let mut key = false;
        for layer in (0..stream.num_layers()).filter_map(|i| stream.layer(i)) {
            for unit in (0..layer.nal_count()).filter_map(|i| layer.nal_unit(i)) {
                let unit = without_start(unit);
                let Some(first) = unit.first() else {
                    continue;
                };
                match first & 0x1F {
                    // They stay the same, and belong elsewhere in these files.
                    SPS => self.sps = unit.to_vec(),
                    PPS => self.pps = unit.to_vec(),
                    kind => {
                        key |= kind == IDR;
                        let length = (unit.len() as u32).to_be_bytes();
                        let written = self.file.write_all(&length);
                        let written = written.and_then(|()| self.file.write_all(unit));
                        written.map_err(|e| e.to_string())?;
                        size += 4 + unit.len() as u32;
                    }
                }
            }
        }
        self.sizes.push(size);
        if key {
            self.keys.push(self.sizes.len() as u32);
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<(), String> {
        if self.sps.len() < 4 || self.pps.is_empty() {
            return Err("the encoder made no pictures".into());
        }
        self.end().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::decoder::Decoder;
    use openh264::formats::YUVSource;

    fn find(file: &[u8], name: &[u8; 4]) -> usize {
        let at = file.windows(4).rposition(|window| window == name);
        at.unwrap() + 4
    }

    fn read(file: &[u8], at: usize) -> usize {
        u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) as usize
    }

    /// Finds the pictures the way players do, and looks at them.
    #[test]
    fn videos_can_be_played() {
        let name = format!("i-create-{}-video.mp4", std::process::id());
        // CI looks at it with another program as well.
        let kept = std::env::var_os("VIDEO_OUT");
        let path = kept
            .clone()
            .map_or(std::env::temp_dir().join(name), Into::into);
        let plan = VideoPlan {
            path: path.clone(),
            width: 640,
            height: 368,
            rate: 30,
            bits_per_second: 2_000_000,
        };
        let light = |picture: usize| 40 + picture * 2;
        let mut writer = create(&plan).unwrap();
        for i in 0..90 {
            let mut nv12 = vec![light(i) as u8; 640 * 368];
            nv12.extend([90, 160].repeat(320 * 184));
            writer.picture(&nv12).unwrap();
        }
        writer.finish().unwrap();
        let file = std::fs::read(&path).unwrap();
        if kept.is_none() {
            std::fs::remove_file(path).unwrap();
        }

        let config = find(&file, b"avcC");
        let sps_size = file[config + 7] as usize;
        let sps = &file[config + 8..][..sps_size];
        let pps_size = file[config + 8 + sps_size + 2] as usize;
        let pps = &file[config + 8 + sps_size + 3..][..pps_size];
        let sizes = find(&file, b"stsz");
        assert_eq!(read(&file, sizes + 8), 90);
        let keys = find(&file, b"stss");
        assert_eq!(read(&file, keys + 4), 2);
        assert_eq!((read(&file, keys + 8), read(&file, keys + 12)), (1, 61));
        let mut at = read(&file, find(&file, b"stco") + 8);

        let start = [0, 0, 0, 1];
        let mut decoder = Decoder::new().unwrap();
        decoder
            .decode(&[&start, sps, &start, pps].concat())
            .unwrap();
        for picture in 0..90 {
            let end = at + read(&file, sizes + 12 + picture * 4);
            let mut stream = Vec::new();
            while at < end {
                let size = read(&file, at);
                stream.extend(start);
                stream.extend(&file[at + 4..][..size]);
                at += 4 + size;
            }
            assert_eq!(at, end);
            let image = decoder.decode(&stream).unwrap().unwrap();
            assert_eq!(image.dimensions(), (640, 368));
            let near = |value: u8, wanted: usize| (value as i32 - wanted as i32).abs() < 6;
            let middle = image.y()[image.strides().0 * 100 + 300];
            assert!(near(middle, light(picture)), "{picture}: {middle}");
            assert!(near(image.u()[500], 90) && near(image.v()[500], 160));
        }
    }
}
