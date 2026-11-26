use awaaz_core_types::context::UiElement;
use awaaz_core_types::guide::GuideStep;
use awaaz_core_types::settings::AppSettings;
use awaaz_core_types::target::{Point, Rect, map_image_point, validate_target_rect};

use crate::capture::CapturedContext;
use crate::foreground::{CaptureGuard, WindowIdentity};
use crate::ui_prune::RawUiElement;
use crate::uia;

#[derive(Clone, Debug)]
pub(crate) struct ResolvedTarget {
    pub rect: Rect,
    pub runtime_id: Option<Vec<i32>>,
    pub identity: WindowIdentity,
}

pub(crate) fn resolve_target(
    capture: &CapturedContext,
    guide: &GuideStep,
    confidence: f64,
    settings: &AppSettings,
) -> Result<Option<ResolvedTarget>, String> {
    if confidence < 0.4 || capture.context.secure_input {
        return Ok(None);
    }
    let (guard, foreground, monitor) = CaptureGuard::new(settings)?;
    if !capture.identity.matches(&foreground, monitor.hmonitor) {
        return Err("The active window changed before the target was selected.".to_owned());
    }

    let resolved = if let Some(element_id) = &guide.target.element_id {
        let element = capture
            .context
            .elements
            .iter()
            .find(|element| &element.id == element_id)
            .ok_or_else(|| "The guide target is no longer available.".to_owned())?;
        let runtime_id = capture.runtime_ids.get(element_id).cloned();
        let fresh = runtime_id
            .as_deref()
            .and_then(|id| uia::resolve_runtime_element(&foreground, id).ok().flatten());
        let rect = match fresh {
            Some(raw) if safe_raw_target(&raw) => raw.rect,
            Some(_) => return Ok(None),
            None => cached_element_rect(element, capture.context.monitor)?,
        };
        Some((rect, runtime_id))
    } else if let Some(point) = guide.target.point {
        let image = capture
            .context
            .image
            .as_ref()
            .ok_or_else(|| "The guide point has no screenshot context.".to_owned())?;
        let physical = map_image_point(
            capture.context.monitor,
            point,
            image.width,
            image.height,
            image.scale_back,
        )
        .map_err(|_| "The guide point is outside the captured screen.".to_owned())?;
        let hit = uia::element_at_point(&foreground, physical)?;
        let rect = match &hit {
            Some(raw) if safe_raw_target(raw) => {
                validate_target_rect(raw.rect, capture.context.monitor)
                    .map_err(|_| "The accessibility target is too large.".to_owned())?;
                raw.rect
            }
            Some(_) => return Ok(None),
            None => point_rect(physical, capture.context.monitor)?,
        };
        Some((rect, hit.and_then(|raw| raw.runtime_id)))
    } else {
        None
    };

    guard.verify(settings)?;
    Ok(resolved.map(|(rect, runtime_id)| ResolvedTarget {
        rect,
        runtime_id,
        identity: capture.identity.clone(),
    }))
}

pub(crate) fn refresh_target(
    resolved: &ResolvedTarget,
    settings: &AppSettings,
) -> Result<Option<Rect>, String> {
    let (guard, foreground, monitor) = CaptureGuard::new(settings)?;
    if !resolved.identity.matches(&foreground, monitor.hmonitor) {
        return Ok(None);
    }
    let Some(runtime_id) = &resolved.runtime_id else {
        return Ok(None);
    };
    let Some(raw) = uia::resolve_runtime_element(&foreground, runtime_id)? else {
        return Ok(None);
    };
    if !safe_raw_target(&raw) {
        return Ok(None);
    }
    guard.verify(settings)?;
    validate_target_rect(raw.rect, monitor.geometry)
        .map(|_| Some(raw.rect))
        .or(Ok(None))
}

fn cached_element_rect(
    element: &UiElement,
    monitor: awaaz_core_types::target::MonitorGeometry,
) -> Result<Rect, String> {
    if element.private || element.is_password || !element.enabled {
        return Err("Private or disabled elements cannot be highlighted.".to_owned());
    }
    validate_target_rect(element.rect, monitor)
        .map_err(|_| "The cached target is no longer safe to highlight.".to_owned())?;
    Ok(element.rect)
}

fn safe_raw_target(raw: &RawUiElement) -> bool {
    !raw.is_password && raw.enabled && !raw.offscreen && raw.rect.width >= 8 && raw.rect.height >= 8
}

fn point_rect(
    point: Point,
    monitor: awaaz_core_types::target::MonitorGeometry,
) -> Result<Rect, String> {
    let mut rect = Rect::new(
        point.x.saturating_sub(16),
        point.y.saturating_sub(16),
        32,
        32,
    );
    let right = monitor.left as i64 + monitor.width as i64;
    let bottom = monitor.top as i64 + monitor.height as i64;
    if point.x < monitor.left
        || point.y < monitor.top
        || point.x as i64 >= right
        || point.y as i64 >= bottom
    {
        return Err("The guide point is outside the active monitor.".to_owned());
    }
    if rect.x < monitor.left {
        rect.x = monitor.left;
    }
    if rect.y < monitor.top {
        rect.y = monitor.top;
    }
    if rect.right() > right {
        rect.x = (right - rect.width as i64) as i32;
    }
    if rect.bottom() > bottom {
        rect.y = (bottom - rect.height as i64) as i32;
    }
    validate_target_rect(rect, monitor)
        .map_err(|_| "The fallback target is outside the active monitor.".to_owned())?;
    Ok(rect)
}

#[cfg(test)]
mod tests {
    use super::{cached_element_rect, point_rect, safe_raw_target};
    use awaaz_core_types::context::UiElement;
    use awaaz_core_types::target::{MonitorGeometry, Point, Rect};

    fn monitor() -> MonitorGeometry {
        MonitorGeometry {
            left: -1920,
            top: -100,
            width: 1920,
            height: 1080,
            scale: 1.0,
        }
    }

    fn element() -> UiElement {
        UiElement {
            id: "e1".to_owned(),
            control_type: "Button".to_owned(),
            name: "Start".to_owned(),
            rect: Rect::new(-1900, 0, 100, 40),
            enabled: true,
            value: None,
            automation_id: None,
            is_password: false,
            focused: false,
            private: false,
        }
    }

    #[test]
    fn cached_targets_must_be_visible_safe_and_on_monitor() {
        let mut value = element();
        assert_eq!(cached_element_rect(&value, monitor()).unwrap(), value.rect);
        value.private = true;
        assert!(cached_element_rect(&value, monitor()).is_err());
        let mut value = element();
        value.enabled = false;
        assert!(cached_element_rect(&value, monitor()).is_err());
    }

    #[test]
    fn fallback_point_rectangle_stays_on_negative_origin_monitor() {
        assert_eq!(
            point_rect(Point { x: -1920, y: -100 }, monitor()).unwrap(),
            Rect::new(-1920, -100, 32, 32)
        );
        assert!(point_rect(Point { x: -5000, y: 0 }, monitor()).is_err());
    }

    #[test]
    fn private_offscreen_and_disabled_raw_targets_are_rejected() {
        let mut raw = crate::ui_prune::RawUiElement {
            process_id: 1,
            control_type: "Button".to_owned(),
            name: "Start".to_owned(),
            rect: Rect::new(0, 0, 100, 40),
            enabled: true,
            offscreen: false,
            value: None,
            automation_id: None,
            is_password: false,
            focused: false,
            runtime_id: None,
        };
        assert!(safe_raw_target(&raw));
        raw.is_password = true;
        assert!(!safe_raw_target(&raw));
    }
}
