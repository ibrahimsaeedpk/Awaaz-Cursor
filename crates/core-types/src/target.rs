use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeTuple};

use crate::error::{CoreError, CoreResult};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(self) -> i64 {
        self.x as i64 + self.width as i64
    }

    pub const fn bottom(self) -> i64 {
        self.y as i64 + self.height as i64
    }

    pub const fn area(self) -> u64 {
        self.width as u64 * self.height as u64
    }

    pub fn center(self) -> Point {
        Point {
            x: self.x.saturating_add(self.width / 2),
            y: self.y.saturating_add(self.height / 2),
        }
    }

    pub fn contains(self, point: Point) -> bool {
        point.x >= self.x
            && point.y >= self.y
            && (point.x as i64) < self.right()
            && (point.y as i64) < self.bottom()
    }

    pub fn intersects(self, other: Self) -> bool {
        (self.x as i64) < other.right()
            && (self.y as i64) < other.bottom()
            && (other.x as i64) < self.right()
            && (other.y as i64) < self.bottom()
    }
}

impl Serialize for Rect {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut tuple = serializer.serialize_tuple(4)?;
        tuple.serialize_element(&self.x)?;
        tuple.serialize_element(&self.y)?;
        tuple.serialize_element(&self.width)?;
        tuple.serialize_element(&self.height)?;
        tuple.end()
    }
}

impl<'de> Deserialize<'de> for Rect {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let values = Vec::<i32>::deserialize(deserializer)?;
        if values.len() != 4 {
            return Err(serde::de::Error::custom(
                "rectangle must contain four values",
            ));
        }
        Ok(Self::new(values[0], values[1], values[2], values[3]))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Serialize for Point {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut tuple = serializer.serialize_tuple(2)?;
        tuple.serialize_element(&self.x)?;
        tuple.serialize_element(&self.y)?;
        tuple.end()
    }
}

impl<'de> Deserialize<'de> for Point {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let values = Vec::<i32>::deserialize(deserializer)?;
        if values.len() != 2 {
            return Err(serde::de::Error::custom("point must contain two values"));
        }
        Ok(Self {
            x: values[0],
            y: values[1],
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorGeometry {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

impl MonitorGeometry {
    pub fn validate(&self) -> CoreResult<()> {
        if self.width == 0 || self.height == 0 {
            return Err(CoreError::InvalidTarget(
                "Monitor dimensions must be positive.".to_owned(),
            ));
        }
        if !self.scale.is_finite() || !(0.5..=8.0).contains(&self.scale) {
            return Err(CoreError::InvalidTarget(
                "Monitor scale is outside the supported range.".to_owned(),
            ));
        }
        Ok(())
    }

    pub const fn screen_area(self) -> u64 {
        self.width as u64 * self.height as u64
    }
}

pub fn map_image_point(
    monitor: MonitorGeometry,
    point: Point,
    image_width: u32,
    image_height: u32,
    scale_back: f64,
) -> CoreResult<Point> {
    monitor.validate()?;
    if image_width == 0
        || image_height == 0
        || !scale_back.is_finite()
        || scale_back <= 0.0
        || point.x < 0
        || point.y < 0
        || point.x as u32 >= image_width
        || point.y as u32 >= image_height
    {
        return Err(CoreError::InvalidTarget(
            "Image point is outside the captured monitor image.".to_owned(),
        ));
    }

    let x = monitor.left as f64 + point.x as f64 * scale_back;
    let y = monitor.top as f64 + point.y as f64 * scale_back;
    if !x.is_finite() || !y.is_finite() {
        return Err(CoreError::InvalidTarget(
            "Mapped target coordinate is not finite.".to_owned(),
        ));
    }

    Ok(Point {
        x: x.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32,
        y: y.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32,
    })
}

pub fn validate_target_rect(rect: Rect, monitor: MonitorGeometry) -> CoreResult<()> {
    monitor.validate()?;
    if rect.width < 8 || rect.height < 8 {
        return Err(CoreError::InvalidTarget(
            "Target rectangle is too small.".to_owned(),
        ));
    }
    if rect.area() as u128 > monitor.screen_area() as u128 * 60 / 100 {
        return Err(CoreError::InvalidTarget(
            "Target rectangle covers too much of the monitor.".to_owned(),
        ));
    }
    if rect.x < monitor.left
        || rect.y < monitor.top
        || rect.right() > monitor.left as i64 + monitor.width as i64
        || rect.bottom() > monitor.top as i64 + monitor.height as i64
    {
        return Err(CoreError::InvalidTarget(
            "Target rectangle is outside the monitor.".to_owned(),
        ));
    }
    Ok(())
}

pub fn smallest_containing_rect<'a>(
    point: Point,
    elements: impl IntoIterator<Item = (&'a str, Rect)>,
) -> Option<(&'a str, Rect)> {
    elements
        .into_iter()
        .filter(|(_, rect)| rect.contains(point) && rect.width > 0 && rect.height > 0)
        .min_by_key(|(_, rect)| rect.area())
}

#[cfg(test)]
mod tests {
    use super::{
        MonitorGeometry, Point, Rect, map_image_point, smallest_containing_rect,
        validate_target_rect,
    };

    fn monitor() -> MonitorGeometry {
        MonitorGeometry {
            left: -1920,
            top: 0,
            width: 2560,
            height: 1440,
            scale: 1.5,
        }
    }

    #[test]
    fn maps_scaled_image_coordinates_to_physical_desktop_coordinates() {
        let mapped = map_image_point(monitor(), Point { x: 800, y: 400 }, 1600, 900, 1.6).unwrap();
        assert_eq!(mapped, Point { x: -640, y: 640 });
    }

    #[test]
    fn rejects_offscreen_and_oversized_targets() {
        assert!(validate_target_rect(Rect::new(-4000, 0, 100, 100), monitor()).is_err());
        assert!(validate_target_rect(Rect::new(-1920, 0, 2500, 1400), monitor()).is_err());
        assert!(validate_target_rect(Rect::new(-100, -100, 100, 100), monitor()).is_err());
    }

    #[test]
    fn handles_extreme_monitor_dimensions_without_overflow() {
        let huge = MonitorGeometry {
            left: 0,
            top: 0,
            width: u32::MAX,
            height: u32::MAX,
            scale: 1.0,
        };

        assert_eq!(huge.screen_area(), u32::MAX as u64 * u32::MAX as u64);
        assert!(validate_target_rect(Rect::new(0, 0, 100, 100), huge).is_ok());
    }

    #[test]
    fn chooses_the_smallest_hit_element() {
        let parent = Rect::new(0, 0, 500, 500);
        let child = Rect::new(100, 100, 50, 50);
        let result = smallest_containing_rect(
            Point { x: 120, y: 120 },
            [("parent", parent), ("child", child)],
        );
        assert_eq!(result.map(|(id, _)| id), Some("child"));
    }
}
