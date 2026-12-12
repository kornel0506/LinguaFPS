use crate::config::Region;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Word {
    pub text: String,
    pub rect: Region,
}
#[derive(Clone, Debug, Serialize)]
pub struct Line {
    pub text: String,
    pub rect: Region,
    pub words: Vec<Word>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct Detection {
    pub text: String,
    pub lines: Vec<Line>,
    pub bounds: Option<Region>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Anchor {
    pub bounds: Region,
    pub lines: Vec<Region>,
    pub speaker: Option<Region>,
    pub alignment: &'static str,
    pub vertical: &'static str,
}

pub fn union(a: Region, b: Region) -> Region {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Region {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
    }
}

pub fn map(rect: Region, area: Region) -> Region {
    Region {
        x: area.x + rect.x * area.width,
        y: area.y + rect.y * area.height,
        width: rect.width * area.width,
        height: rect.height * area.height,
    }
}

pub fn from_pixels(x: f64, y: f64, w: f64, h: f64, width: u32, height: u32) -> Option<Region> {
    let left = x.max(0.0).min(width as f64);
    let top = y.max(0.0).min(height as f64);
    let right = (x + w).min(width as f64).max(left);
    let bottom = (y + h).min(height as f64).max(top);
    (right > left && bottom > top).then_some(Region {
        x: left / width as f64,
        y: top / height as f64,
        width: (right - left) / width as f64,
        height: (bottom - top) / height as f64,
    })
}

pub fn anchor(detection: &Detection, area: Region) -> Option<Anchor> {
    let raw = map(detection.bounds?, area);
    let lines: Vec<_> = detection.lines.iter().map(|l| map(l.rect, area)).collect();
    let first = *lines.first()?;
    let alignment = if lines.len() > 1 {
        let left = lines.iter().map(|l| (l.x - first.x).abs()).sum::<f64>();
        let right = lines
            .iter()
            .map(|l| (l.x + l.width - first.x - first.width).abs())
            .sum::<f64>();
        let middle = lines
            .iter()
            .map(|l| (l.x + l.width * 0.5 - first.x - first.width * 0.5).abs())
            .sum::<f64>();
        if left + 0.005 < middle.min(right) {
            "left"
        } else if right + 0.005 < middle {
            "right"
        } else {
            "center"
        }
    } else if raw.x + raw.width * 0.5 < 0.32 {
        "left"
    } else if raw.x + raw.width * 0.5 > 0.68 {
        "right"
    } else {
        "center"
    };
    let center = raw.y + raw.height / 2.0;
    let vertical = if center < 0.34 {
        "top"
    } else if center > 0.66 {
        "bottom"
    } else {
        "middle"
    };
    let speaker = detection.lines.first().and_then(|line| {
        let (name, _) = line.text.split_once(':')?;
        if name.len() > 32 || name.split_whitespace().count() > 4 {
            return None;
        }
        line.words
            .iter()
            .take(name.split_whitespace().count())
            .map(|word| map(word.rect, area))
            .reduce(union)
    });
    Some(Anchor {
        bounds: raw,
        lines,
        speaker,
        alignment,
        vertical,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maps_rounded_capture_crop_and_preserves_speaker_position() {
        let rect = Region {
            x: 0.2,
            y: 0.1,
            width: 0.5,
            height: 0.3,
        };
        let d = Detection {
            text: "Mara: Hold!".into(),
            bounds: Some(rect),
            lines: vec![Line {
                text: "Mara: Hold!".into(),
                rect,
                words: vec![Word {
                    text: "Mara:".into(),
                    rect,
                }],
            }],
        };
        let area = Region {
            x: 0.1,
            y: 0.6,
            width: 0.8,
            height: 0.4,
        };
        let a = anchor(&d, area).unwrap();
        assert!((a.bounds.x - 0.26).abs() < 1e-9);
        assert!((a.speaker.unwrap().y - 0.64).abs() < 1e-9);
    }
}
