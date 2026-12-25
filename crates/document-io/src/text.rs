//! The words of text layers, beside their pixels. Versions that do not know them show the pixels,
//! and leave the words out when they save, so the two never contradict each other.

use core_engine::{FontRef, TextAlign, TextBlock, TextOutline};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
struct FileText {
    content: String,
    family: String,
    style: String,
    /// In hexadecimal, as large numbers are not safe in every program.
    font: String,
    #[serde(default)]
    index: u32,
    size: f32,
    color: [f32; 3],
    align: String,
    line_spacing: f32,
    letter_spacing: f32,
    #[serde(default)]
    bold: bool,
    #[serde(default)]
    italic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outline: Option<FileOutline>,
    pos: [f32; 2],
    angle: f32,
    stretch: [f32; 2],
    bounds: [[f32; 2]; 2],
}

#[derive(Serialize, Deserialize)]
struct FileOutline {
    color: [f32; 3],
    width: f32,
}

pub fn to_file(text: &TextBlock) -> Option<Value> {
    let file = FileText {
        content: text.content.clone(),
        family: text.font.family.clone(),
        style: text.font.style.clone(),
        font: format!("{:016x}", text.font.hash),
        index: text.font.index,
        size: text.size,
        color: text.color,
        align: match text.align {
            TextAlign::Left => "left",
            TextAlign::Center => "center",
            TextAlign::Right => "right",
        }
        .into(),
        line_spacing: text.line_spacing,
        letter_spacing: text.letter_spacing,
        bold: text.bold,
        italic: text.italic,
        outline: text.outline.map(|outline| FileOutline {
            color: outline.color,
            width: outline.width,
        }),
        pos: text.pos.into(),
        angle: text.angle,
        stretch: text.stretch.into(),
        bounds: text.bounds.map(Into::into),
    };
    serde_json::to_value(file).ok()
}

/// `None` if it makes no sense. The layer is ordinary paint then, which is no reason not to open
/// the document.
pub fn from_file(value: Value) -> Option<TextBlock> {
    let file: FileText = serde_json::from_value(value).ok()?;
    let text = TextBlock {
        content: file.content,
        font: FontRef {
            family: file.family,
            style: file.style,
            hash: u64::from_str_radix(&file.font, 16).ok()?,
            index: file.index,
        },
        size: file.size,
        color: file.color,
        align: match file.align.as_str() {
            "left" => TextAlign::Left,
            "center" => TextAlign::Center,
            "right" => TextAlign::Right,
            _ => return None,
        },
        line_spacing: file.line_spacing,
        letter_spacing: file.letter_spacing,
        bold: file.bold,
        italic: file.italic,
        outline: file.outline.map(|outline| TextOutline {
            color: outline.color,
            width: outline.width,
        }),
        pos: file.pos.into(),
        angle: file.angle,
        stretch: file.stretch.into(),
        bounds: file.bounds.map(Into::into),
    };
    text.is_valid().then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comes_back_as_it_was() {
        let text = TextBlock {
            content: "¡Hola!\nSeñora".into(),
            font: FontRef {
                family: "Bangers".into(),
                style: "Regular".into(),
                hash: u64::MAX - 5,
                index: 2,
            },
            size: 33.3,
            align: TextAlign::Right,
            italic: true,
            outline: Some(TextOutline {
                color: [0.1, 0.2, 0.3],
                width: 0.07,
            }),
            pos: [12.5, -3.0].into(),
            angle: 0.1,
            stretch: [-1.0, 1.0].into(),
            bounds: [[-0.1, 0.0].into(), [5.0, 2.0].into()],
            ..Default::default()
        };
        let value = to_file(&text).unwrap();
        assert_eq!(from_file(value.clone()), Some(text));
        for (name, odd) in [
            ("size", Value::from(-3)),
            ("size", Value::Null),
            ("align", Value::from("up")),
            ("font", Value::from("hello")),
            ("pos", serde_json::json!([1e30, 0])),
            ("content", Value::from("a".repeat(50_000))),
        ] {
            let mut value = value.clone();
            value[name] = odd;
            assert_eq!(from_file(value), None, "{name}");
        }
    }
}
