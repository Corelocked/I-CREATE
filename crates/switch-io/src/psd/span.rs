use super::Problem;
use std::cell::RefCell;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::rc::Rc;

const BUFFER: u64 = 16 << 10;

/// The whole file, for spans of it.
pub struct Source<R> {
    file: Rc<RefCell<R>>,
    pub length: u64,
}

impl<R: Read + Seek> Source<R> {
    pub fn new(mut file: R) -> Result<Self, Problem> {
        let length = file.seek(SeekFrom::End(0))?;
        Ok(Self {
            file: Rc::new(RefCell::new(file)),
            length,
        })
    }

    /// Never beyond the end of the file.
    pub fn span(&self, range: Range<u64>) -> Result<Span<R>, Problem> {
        if range.start > range.end || range.end > self.length {
            return Err(Problem::Damaged);
        }
        Ok(Span {
            file: self.file.clone(),
            next: range.start,
            end: range.end,
            buffer: Vec::new(),
            at: 0,
        })
    }
}

/// A part of the file that is read from its start. Many can be read side by side, which is
/// needed because the channels of a layer come one after the other.
pub struct Span<R> {
    file: Rc<RefCell<R>>,
    /// What comes after the buffer.
    next: u64,
    end: u64,
    buffer: Vec<u8>,
    at: usize,
}

impl<R: Read + Seek> Span<R> {
    fn buffered(&self) -> u64 {
        (self.buffer.len() - self.at) as u64
    }

    /// Where in the file it is.
    pub fn position(&self) -> u64 {
        self.next - self.buffered()
    }

    pub fn left(&self) -> u64 {
        self.end - self.position()
    }

    pub fn skip(&mut self, count: u64) -> Result<(), Problem> {
        if count > self.left() {
            return Err(Problem::Damaged);
        }
        if count <= self.buffered() {
            self.at += count as usize;
        } else {
            self.next += count - self.buffered();
            self.buffer.clear();
            self.at = 0;
        }
        Ok(())
    }

    /// The next so many bytes as a span of their own, which this one continues after.
    pub fn part(&mut self, count: u64) -> Result<Self, Problem> {
        let next = self.position();
        self.skip(count)?;
        Ok(Self {
            file: self.file.clone(),
            next,
            end: next + count,
            buffer: Vec::new(),
            at: 0,
        })
    }

    /// The same place once more, from somewhere before its end.
    pub fn again(&self, next: u64) -> Self {
        Self {
            file: self.file.clone(),
            next: next.min(self.end),
            end: self.end,
            buffer: Vec::new(),
            at: 0,
        }
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], Problem> {
        let mut bytes = [0; N];
        self.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    pub fn u8(&mut self) -> Result<u8, Problem> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u16(&mut self) -> Result<u16, Problem> {
        self.array().map(u16::from_be_bytes)
    }

    pub fn i16(&mut self) -> Result<i16, Problem> {
        self.array().map(i16::from_be_bytes)
    }

    pub fn u32(&mut self) -> Result<u32, Problem> {
        self.array().map(u32::from_be_bytes)
    }

    pub fn i32(&mut self) -> Result<i32, Problem> {
        self.array().map(i32::from_be_bytes)
    }

    /// Of something. Large files have more room for it in some places.
    pub fn length(&mut self, large: bool) -> Result<u64, Problem> {
        if large {
            self.array().map(u64::from_be_bytes)
        } else {
            self.u32().map(u64::from)
        }
    }

    /// All that is left, if that is not more than expected.
    pub fn rest(&mut self, most: u64) -> Result<Vec<u8>, Problem> {
        if self.left() > most {
            return Err(Problem::Damaged);
        }
        let mut bytes = vec![0; self.left() as usize];
        self.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}

impl<R: Read + Seek> Read for Span<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.buffered() == 0 {
            let count = BUFFER.min(self.end - self.next) as usize;
            if count == 0 {
                return Ok(0);
            }
            self.at = 0;
            self.buffer.resize(count, 0);
            let mut file = self.file.borrow_mut();
            let read = file
                .seek(SeekFrom::Start(self.next))
                .and_then(|_| file.read(&mut self.buffer));
            self.buffer.truncate(*read.as_ref().unwrap_or(&0));
            self.next += read? as u64;
        }
        let count = out.len().min(self.buffer.len() - self.at);
        out[..count].copy_from_slice(&self.buffer[self.at..][..count]);
        self.at += count;
        Ok(count)
    }
}
