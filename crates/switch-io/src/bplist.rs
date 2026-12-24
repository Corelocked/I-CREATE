//! Apple's binary property lists, as far as archived objects need them.
//!
//! Objects refer to each other by number, also in circles, so they are only followed one step
//! at a time.

use crate::Error;
use crate::bytes::Bytes;

#[derive(Debug, PartialEq)]
pub enum Object {
    Number(f64),
    Flag(bool),
    Text(String),
    /// A reference to something in the list of archived objects.
    Archived(usize),
    Array(Vec<usize>),
    /// Keys and values.
    Map(Vec<(usize, usize)>),
    Other,
}

/// Something that was archived with all that belongs to it.
pub struct Archive {
    objects: Vec<Object>,
    /// Numbers of the archived ones.
    archived: Vec<usize>,
    root: usize,
}

impl Archive {
    pub fn read(file: &[u8]) -> Result<Self, Error> {
        if !file.starts_with(b"bplist00") {
            return Err(Error::WrongKind);
        }
        let trailer = file.len().checked_sub(32).ok_or(Error::Unreadable)?;
        let mut end = Bytes(&file[trailer..]);
        end.take(6)?;
        let (offset_size, number_size) = (end.u8()? as usize, end.u8()? as usize);
        let mut number = || Ok::<_, Error>(end.i64()? as u64);
        let (count, top, table) = (number()?, number()?, number()?);
        let sizes = 1..=8;
        if !sizes.contains(&offset_size) || !sizes.contains(&number_size) {
            return Err(Error::Unreadable);
        }
        // Each takes at least one byte, and one in the table.
        if count > file.len() as u64 || table > file.len() as u64 {
            return Err(Error::Unreadable);
        }
        let mut offsets = Bytes(&file[table as usize..]);
        let mut objects = Vec::new();
        // Objects may overlap, so that small files could ask for a lot.
        let mut allowed = file.len() * 4;
        for _ in 0..count {
            let offset = integer(&mut offsets, offset_size)? as usize;
            let bytes = Bytes(file.get(offset..).ok_or(Error::Unreadable)?);
            objects.push(object(bytes, number_size, &mut allowed)?);
        }
        let mut archive = Self {
            objects,
            archived: Vec::new(),
            root: 0,
        };
        let top = top as usize;
        let Some(Object::Array(archived)) = archive.entry(top, "$objects") else {
            return Err(Error::Unreadable);
        };
        let archived = archived.clone();
        let root = match archive.entry(top, "$top") {
            Some(Object::Map(entries)) => entries.first().map(|(_, value)| *value),
            _ => None,
        };
        let root = root.and_then(|root| archive.objects.get(root));
        let Some(&Object::Archived(root)) = root else {
            return Err(Error::Unreadable);
        };
        archive.root = *archived.get(root).ok_or(Error::Unreadable)?;
        archive.archived = archived;
        Ok(archive)
    }

    /// A value in one of the maps.
    fn entry(&self, map: usize, name: &str) -> Option<&Object> {
        let Object::Map(entries) = self.objects.get(map)? else {
            return None;
        };
        let is_name = |key: usize| match self.objects.get(key) {
            Some(Object::Text(text)) => text == name,
            _ => false,
        };
        let (_, value) = entries.iter().find(|(key, _)| is_name(*key))?;
        self.objects.get(*value)
    }

    /// `None` also if it is there without a value.
    fn followed<'a>(&'a self, object: &'a Object) -> Option<&'a Object> {
        match object {
            Object::Archived(0) => None,
            Object::Archived(index) => self.objects.get(*self.archived.get(*index)?),
            object => Some(object),
        }
    }

    /// A property of the root object.
    pub fn get(&self, name: &str) -> Option<&Object> {
        self.followed(self.entry(self.root, name)?)
    }

    /// The texts in an archived list that is a property of a property of the root object.
    pub fn texts(&self, name: &str, inner: &str) -> Vec<&str> {
        let list = || {
            let Object::Map(entries) = self.get(name)? else {
                return None;
            };
            let property = |entries: &[(usize, usize)], name: &str| {
                let is = |key: usize| matches!(&self.objects.get(key), Some(Object::Text(t)) if t == name);
                let (_, value) = entries.iter().find(|(key, _)| is(*key))?;
                self.objects.get(*value).and_then(|o| self.followed(o))
            };
            let Object::Map(list) = property(entries, inner)? else {
                return None;
            };
            property(list, "NS.objects")
        };
        let Some(Object::Array(items)) = list() else {
            return Vec::new();
        };
        let items = items.iter().filter_map(|&i| self.objects.get(i));
        items
            .filter_map(|item| match self.followed(item)? {
                Object::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }
}

fn integer(bytes: &mut Bytes<'_>, size: usize) -> Result<u64, Error> {
    let bytes = bytes.take(size)?.iter();
    Ok(bytes.fold(0, |all, &byte| all << 8 | byte as u64))
}

fn object(mut bytes: Bytes<'_>, number_size: usize, allowed: &mut usize) -> Result<Object, Error> {
    let marker = bytes.u8()?;
    let (kind, low) = (marker >> 4, marker & 15);
    let length = match kind {
        0x5 | 0x6 | 0xa | 0xd if low == 15 => {
            let size = bytes.u8()?;
            if size >> 4 != 1 || size & 15 > 3 {
                return Err(Error::Unreadable);
            }
            integer(&mut bytes, 1 << (size & 15))? as usize
        }
        _ => low as usize,
    };
    if matches!(kind, 0x5 | 0x6 | 0xa | 0xd) {
        *allowed = allowed.checked_sub(length).ok_or(Error::Unreadable)?;
        if length > bytes.0.len() {
            return Err(Error::Unreadable);
        }
    }
    let mut numbers = |count: usize| -> Result<Vec<usize>, Error> {
        (0..count)
            .map(|_| Ok(integer(&mut bytes, number_size)? as usize))
            .collect()
    };
    Ok(match (kind, low) {
        (0x0, 8) => Object::Flag(false),
        (0x0, 9) => Object::Flag(true),
        // Smaller ones are never negative.
        (0x1, 0..=2) => Object::Number(integer(&mut bytes, 1 << low)? as f64),
        (0x1, 3) => Object::Number(bytes.i64()? as f64),
        (0x2, 2) => Object::Number(bytes.f32()? as f64),
        (0x2, 3) => Object::Number(bytes.f64()?),
        (0x5, _) => Object::Text(String::from_utf8_lossy(bytes.take(length)?).into_owned()),
        (0x6, _) => {
            let units = bytes.take(length * 2)?.as_chunks::<2>().0.iter();
            let units: Vec<u16> = units.map(|u| u16::from_be_bytes(*u)).collect();
            Object::Text(String::from_utf16_lossy(&units))
        }
        (0x8, 0..=7) => Object::Archived(integer(&mut bytes, low as usize + 1)? as usize),
        (0xa, _) => Object::Array(numbers(length)?),
        (0xd, _) => {
            let keys = numbers(length)?;
            Object::Map(keys.into_iter().zip(numbers(length)?).collect())
        }
        _ => Object::Other,
    })
}
