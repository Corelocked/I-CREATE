//! Gradients that the user made, and how the gradient tool was left.

use serde::{Deserialize, Serialize};

const MOST_STOPS: usize = 8;
const MAX_GRADIENTS: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedStop {
    /// From 0 to 1.
    pub at: f32,
    /// sRGB.
    pub color: [f32; 3],
    pub strength: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedGradient {
    #[serde(default)]
    pub name: String,
    /// Between two and eight, in order.
    pub stops: Vec<SavedStop>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gradients {
    #[serde(deserialize_with = "those_that_can_be_read")]
    pub own: Vec<SavedGradient>,
    /// Which one is chosen, in words that later versions still know.
    pub chosen: String,
    pub kind: String,
    pub reversed: bool,
    pub strength: f32,
    /// The colour that gradients go to from the one that is painted with.
    pub second: [f32; 3],
}

impl Default for Gradients {
    fn default() -> Self {
        Self {
            own: Vec::new(),
            chosen: String::new(),
            kind: String::new(),
            reversed: false,
            strength: 1.0,
            second: [1.0; 3],
        }
    }
}

/// One that is damaged should not cost the others.
fn those_that_can_be_read<'de, D>(input: D) -> Result<Vec<SavedGradient>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let all = Vec::<serde_json::Value>::deserialize(input)?;
    let read = all.into_iter().flat_map(serde_json::from_value);
    Ok(read.collect())
}

impl Gradients {
    /// Make sure that all of it can be used.
    pub fn tidy(&mut self) {
        let part = |v: f32| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        for gradient in &mut self.own {
            for stop in &mut gradient.stops {
                stop.at = part(stop.at);
                stop.strength = part(stop.strength);
                stop.color = stop.color.map(part);
            }
            gradient.stops.sort_by(|a, b| a.at.total_cmp(&b.at));
            gradient.stops.truncate(MOST_STOPS);
        }
        self.own.retain(|gradient| gradient.stops.len() >= 2);
        self.own.truncate(MAX_GRADIENTS);
        self.strength = part(self.strength).max(0.01);
        self.second = self.second.map(part);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_gradients_are_put_right_or_left_out() {
        let stop = r#"{"at": 0.5, "color": [1, 7, -2], "strength": 3}"#;
        let many = [stop; 12].join(",");
        let text = format!(
            r#"{{"own": [
                {{"name": "One", "stops": [{stop}]}},
                {{"stops": [{stop}, {{"at": -1, "color": [0, 0, 0], "strength": 0.5}}]}},
                {{"stops": 5}}, 7, {{"stops": [{many}]}}
            ], "strength": 9, "new": true}}"#
        );
        let mut read: Gradients = serde_json::from_str(&text).unwrap();
        read.tidy();
        assert_eq!(read.own.len(), 2);
        let [first, second] = &read.own[0].stops[..] else {
            panic!("{read:?}")
        };
        assert_eq!((first.at, second.at), (0.0, 0.5));
        assert_eq!((second.color, second.strength), ([1.0, 1.0, 0.0], 1.0));
        assert_eq!(read.own[1].stops.len(), MOST_STOPS);
        assert_eq!((read.strength, read.second), (1.0, [1.0; 3]));
        let again: Gradients =
            serde_json::from_str(&serde_json::to_string(&read).unwrap()).unwrap();
        assert_eq!(again, read);
    }
}
