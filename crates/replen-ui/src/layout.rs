//! Deterministic box layout shared by native and web frontends.

use serde::{Deserialize, Serialize};

/// Width and height in backend units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

/// A point and extent in backend units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    #[must_use]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[must_use]
    pub const fn right(&self) -> i32 {
        self.x + self.width
    }

    #[must_use]
    pub const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    #[must_use]
    pub const fn contains_rect(&self, other: Self) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }
}

/// Four-sided spacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Edges {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl Edges {
    #[must_use]
    pub const fn all(value: i32) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }

    #[must_use]
    pub const fn horizontal(&self) -> i32 {
        self.left + self.right
    }

    #[must_use]
    pub const fn vertical(&self) -> i32 {
        self.top + self.bottom
    }
}

/// Main axis of a flex container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Axis {
    Row,
    Column,
}

/// Measurement seam supplied by a backend.
pub trait TextMeasure {
    fn width(&self, text: &str) -> i32;
    fn line_height(&self) -> i32;
}

/// Layout constraints for one box.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutBox {
    pub axis: Axis,
    pub gap: i32,
    pub padding: Edges,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i32>,
    #[serde(default)]
    pub grow: f32,
}

impl Default for LayoutBox {
    fn default() -> Self {
        Self {
            axis: Axis::Column,
            gap: 0,
            padding: Edges::default(),
            width: None,
            height: None,
            grow: 0.0,
        }
    }
}

/// One laid-out child.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaidOut {
    pub key: String,
    pub rect: Rect,
}

/// Lay out fixed-size children inside `area` along `axis`, wrapping when the
/// main axis overflows.
#[must_use]
pub fn flow(
    area: Rect,
    layout: &LayoutBox,
    children: &[Size],
    measure: &dyn TextMeasure,
) -> Vec<LaidOut> {
    let inner = Rect::new(
        area.x + layout.padding.left,
        area.y + layout.padding.top,
        (area.width - layout.padding.horizontal()).max(0),
        (area.height - layout.padding.vertical()).max(0),
    );
    let mut cursor_x = inner.x;
    let mut cursor_y = inner.y;
    let mut line_height = 0;
    let mut result = Vec::with_capacity(children.len());
    for (index, child) in children.iter().enumerate() {
        let width = layout.width.unwrap_or(child.width);
        let height = layout
            .height
            .unwrap_or(child.height)
            .max(measure.line_height());
        if layout.axis == Axis::Row && cursor_x > inner.x && cursor_x + width > inner.right() {
            cursor_x = inner.x;
            cursor_y += line_height + layout.gap;
            line_height = 0;
        }
        result.push(LaidOut {
            key: format!("child-{index}"),
            rect: Rect::new(cursor_x, cursor_y, width, height),
        });
        match layout.axis {
            Axis::Row => {
                cursor_x += width + layout.gap;
                line_height = line_height.max(height);
            }
            Axis::Column => {
                cursor_y += height + layout.gap;
            }
        }
    }
    result
}

fn nonnegative_i32_to_f32(value: i32) -> f32 {
    // Every terminal coordinate fits u16, and `f32` represents every u16
    // exactly, so the common path is a lossless widening. The fallback keeps
    // the round-to-nearest conversion for a total outside that range.
    u16::try_from(value).map_or_else(
        |_| value.to_string().parse::<f32>().unwrap_or(f32::MAX),
        f32::from,
    )
}

fn floor_f32_to_i32(value: f32) -> i32 {
    let value = f64::from(value);
    if value.is_nan() || value <= 0.0 {
        return 0;
    }
    if value >= f64::from(i32::MAX) {
        return i32::MAX;
    }
    let mut low = 0i32;
    let mut high = i32::MAX;
    while low < high {
        let span = high - low;
        let mid = low + span / 2 + span % 2;
        if f64::from(mid) <= value {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}

/// Distribute available space among growing children.
#[must_use]
pub fn distribute(total: i32, weights: &[f32], minimum: &[i32]) -> Vec<i32> {
    let count = weights.len().min(minimum.len());
    let mut sizes: Vec<i32> = (0..count).map(|index| minimum[index].max(0)).collect();
    let used: i32 = sizes.iter().sum();
    let remaining = (total - used).max(0);
    let weight_sum: f32 = weights[..count]
        .iter()
        .copied()
        .filter(|weight| *weight > 0.0)
        .sum();
    if weight_sum > 0.0 {
        let remaining_f = nonnegative_i32_to_f32(remaining);
        let mut distributed = 0;
        for index in 0..count {
            if weights[index] > 0.0 {
                let share = floor_f32_to_i32((remaining_f * weights[index] / weight_sum).floor());
                sizes[index] += share;
                distributed += share;
            }
        }
        if let Some(index) = weights[..count].iter().position(|weight| *weight > 0.0) {
            sizes[index] += remaining - distributed;
        }
    }
    sizes
}

#[cfg(test)]
mod tests {
    use super::{Axis, Edges, LayoutBox, Rect, Size, TextMeasure, distribute, flow};

    struct Mono;
    impl TextMeasure for Mono {
        fn width(&self, text: &str) -> i32 {
            i32::try_from(text.chars().count()).unwrap_or(i32::MAX)
        }
        fn line_height(&self) -> i32 {
            1
        }
    }

    #[test]
    fn flow_wraps_row_children_inside_area() {
        let area = Rect::new(0, 0, 11, 10);
        let layout = LayoutBox {
            axis: Axis::Row,
            gap: 1,
            padding: Edges::all(1),
            ..LayoutBox::default()
        };
        let out = flow(
            area,
            &layout,
            &[
                Size {
                    width: 4,
                    height: 2,
                },
                Size {
                    width: 4,
                    height: 2,
                },
                Size {
                    width: 4,
                    height: 2,
                },
            ],
            &Mono,
        );
        assert_eq!(out[0].rect, Rect::new(1, 1, 4, 2));
        assert_eq!(out[1].rect, Rect::new(6, 1, 4, 2));
        assert_eq!(out[2].rect, Rect::new(1, 4, 4, 2));
    }

    #[test]
    fn distribute_adds_remainder_to_first_growing_child() {
        let sizes = distribute(100, &[1.0, 1.0], &[10, 10]);
        assert_eq!(sizes.iter().sum::<i32>(), 100);
        assert_eq!(sizes[0], 50);
        assert_eq!(sizes[1], 50);
    }
}
