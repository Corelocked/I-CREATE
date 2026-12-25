//! One channel of a picture, row by row, however it is stored.

use super::Problem;
use super::pack::unpack;
use super::span::Span;
use flate2::read::ZlibDecoder;
use std::io::{Read, Seek};

const PLAIN: u16 = 0;
const PACKED: u16 = 1;
const ZIP: u16 = 2;
/// Each value is the difference to the one before.
const ZIP_PREDICTED: u16 = 3;

/// What a channel looks like.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub width: u32,
    pub height: u32,
    /// Of one value: 1, 8, 16 or 32.
    pub bits: u16,
    /// In a file of the large kind.
    pub large: bool,
}

impl Shape {
    fn row(&self) -> usize {
        (self.width as usize * self.bits as usize).div_ceil(8)
    }
}

pub struct Rows<R> {
    bits: u16,
    how: How<R>,
    /// The current one, as it is in the file.
    row: Vec<u8>,
    spare: Vec<u8>,
}

enum How<R> {
    Plain(Span<R>),
    Packed {
        /// Of the rows that are left, last first.
        lengths: Vec<u32>,
        data: Span<R>,
    },
    Zip {
        data: Box<ZlibDecoder<Span<R>>>,
        predicted: bool,
    },
}

/// How many bytes each row takes.
fn lengths<R: Read + Seek>(
    data: &mut Span<R>,
    count: u64,
    large: bool,
) -> Result<Vec<u32>, Problem> {
    let size = if large { 4 } else { 2 };
    let mut table = data.part(count * size)?;
    let next = |_| {
        if large {
            table.u32()
        } else {
            table.u16().map(u32::from)
        }
    };
    (0..count).map(next).collect()
}

impl<R: Read + Seek> Rows<R> {
    /// Of a layer, where each channel says how it is stored.
    pub fn of_layer(mut data: Span<R>, shape: Shape) -> Result<Self, Problem> {
        let kind = data.u16()?;
        let mut all = Self::several(data, kind, shape, 1, 1)?;
        Ok(all.remove(0))
    }

    /// Of the whole picture, which says it once. Only the first `wanted` channels.
    pub fn of_picture(
        mut data: Span<R>,
        shape: Shape,
        channels: u16,
        wanted: u16,
    ) -> Result<Vec<Self>, Problem> {
        let kind = data.u16()?;
        Self::several(data, kind, shape, channels, wanted)
    }

    fn several(
        mut data: Span<R>,
        kind: u16,
        shape: Shape,
        channels: u16,
        wanted: u16,
    ) -> Result<Vec<Self>, Problem> {
        let size = shape.row() as u64 * shape.height as u64;
        let mut table = Vec::new();
        if kind == PACKED {
            table = lengths(
                &mut data,
                shape.height as u64 * channels as u64,
                shape.large,
            )?;
        }
        let mut all = Vec::new();
        for channel in 0..wanted as usize {
            let how = match kind {
                PLAIN => How::Plain(data.part(size)?),
                PACKED => {
                    let rows = shape.height as usize;
                    let mut lengths = table[channel * rows..][..rows].to_vec();
                    let size = lengths.iter().map(|&length| length as u64).sum();
                    lengths.reverse();
                    How::Packed {
                        lengths,
                        data: data.part(size)?,
                    }
                }
                ZIP | ZIP_PREDICTED => {
                    // They are packed together, so each has to find its place again.
                    let start = data.position();
                    let own = data.part(data.left())?;
                    data = own.again(start);
                    How::Zip {
                        data: Box::new(ZlibDecoder::new(own)),
                        predicted: kind == ZIP_PREDICTED,
                    }
                }
                _ => return Err(Problem::Damaged),
            };
            let mut rows = Self {
                bits: shape.bits,
                row: vec![0; shape.row()],
                spare: Vec::new(),
                how,
            };
            if matches!(rows.how, How::Zip { .. }) {
                rows.skip(channel as u32 * shape.height)?;
            }
            all.push(rows);
        }
        Ok(all)
    }

    pub fn skip(&mut self, count: u32) -> Result<(), Problem> {
        match &mut self.how {
            How::Plain(data) => data.skip(self.row.len() as u64 * count as u64),
            How::Packed { lengths, data } => {
                let left = lengths.len().checked_sub(count as usize);
                let skipped = lengths.split_off(left.ok_or(Problem::Damaged)?);
                data.skip(skipped.iter().map(|&length| length as u64).sum())
            }
            How::Zip { data, .. } => {
                for _ in 0..count {
                    data.read_exact(&mut self.row)?;
                }
                Ok(())
            }
        }
    }

    /// The next row with 8 bits for each value. Colours of 32 bits are not encoded in the file.
    pub fn next(&mut self, out: &mut [u8], is_color: bool) -> Result<(), Problem> {
        match &mut self.how {
            How::Plain(data) => data.read_exact(&mut self.row)?,
            How::Packed { lengths, data } => {
                let length = lengths.pop().ok_or(Problem::Damaged)? as usize;
                // Nothing makes it that much longer.
                if length > self.row.len() * 2 + 256 {
                    return Err(Problem::Damaged);
                }
                self.spare.resize(length, 0);
                data.read_exact(&mut self.spare)?;
                if !unpack(&self.spare, &mut self.row) {
                    return Err(Problem::Damaged);
                }
            }
            How::Zip { data, predicted } => {
                data.read_exact(&mut self.row)?;
                if *predicted {
                    add_up(&mut self.row, self.bits, &mut self.spare);
                }
            }
        }
        reduce(&self.row, self.bits, is_color, out);
        Ok(())
    }
}

/// Undo the prediction.
fn add_up(row: &mut [u8], bits: u16, spare: &mut Vec<u8>) {
    if bits == 16 {
        let mut last = 0u16;
        for value in row.as_chunks_mut::<2>().0 {
            last = last.wrapping_add(u16::from_be_bytes(*value));
            *value = last.to_be_bytes();
        }
        return;
    }
    let mut last = 0u8;
    for value in row.iter_mut() {
        last = last.wrapping_add(*value);
        *value = last;
    }
    if bits == 32 {
        // The first bytes of all values come first, then all of the second ones, and so on.
        spare.clear();
        spare.extend_from_slice(row);
        let width = row.len() / 4;
        for (x, value) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *value = std::array::from_fn(|byte| spare[byte * width + x]);
        }
    }
}

fn reduce(row: &[u8], bits: u16, is_color: bool, out: &mut [u8]) {
    match bits {
        // Ink, so 1 is black.
        1 => {
            for (x, out) in out.iter_mut().enumerate() {
                *out = if row[x / 8] >> (7 - x % 8) & 1 == 1 {
                    0
                } else {
                    255
                };
            }
        }
        16 => {
            for (value, out) in row.as_chunks::<2>().0.iter().zip(out) {
                *out = ((u16::from_be_bytes(*value) as u32 * 255 + 32767) / 65535) as u8;
            }
        }
        32 => {
            for (value, out) in row.as_chunks::<4>().0.iter().zip(out) {
                // What is no number becomes 0 in the end.
                let value = f32::from_be_bytes(*value).clamp(0.0, 1.0);
                let value = if is_color { encoded(value) } else { value };
                *out = (value * 255.0).round() as u8;
            }
        }
        _ => out.copy_from_slice(&row[..out.len()]),
    }
}

/// Linear light as sRGB.
pub fn encoded(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}
