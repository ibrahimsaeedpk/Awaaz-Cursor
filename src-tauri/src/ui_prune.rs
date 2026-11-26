use std::collections::BTreeMap;

use awaaz_core_types::context::{MAX_ELEMENTS, UiElement};
use awaaz_core_types::target::{MonitorGeometry, Point, Rect};

#[derive(Clone, Debug)]
pub(crate) struct RawUiElement {
    pub process_id: u32,
    pub control_type: String,
    pub name: String,
    pub rect: Rect,
    pub enabled: bool,
    pub offscreen: bool,
    pub value: Option<String>,
    pub automation_id: Option<String>,
    pub is_password: bool,
    pub focused: bool,
    pub runtime_id: Option<Vec<i32>>,
}

#[derive(Debug)]
pub(crate) struct PrunedUi {
    pub elements: Vec<UiElement>,
    pub runtime_ids: BTreeMap<String, Vec<i32>>,
    pub secure_input: bool,
    pub truncated: bool,
}

fn clip_to_monitor(rect: Rect, monitor: MonitorGeometry) -> Option<Rect> {
    let left = rect.x.max(monitor.left);
    let top = rect.y.max(monitor.top);
    let right = rect.right().min(monitor.left as i64 + monitor.width as i64);
    let bottom = rect
        .bottom()
        .min(monitor.top as i64 + monitor.height as i64);
    if right <= left as i64 || bottom <= top as i64 {
        return None;
    }
    Some(Rect::new(
        left,
        top,
        (right - left as i64).min(i32::MAX as i64) as i32,
        (bottom - top as i64).min(i32::MAX as i64) as i32,
    ))
}

fn is_interactive(control_type: &str) -> bool {
    matches!(
        control_type,
        "Button"
            | "Calendar"
            | "CheckBox"
            | "ComboBox"
            | "Edit"
            | "Hyperlink"
            | "ListItem"
            | "MenuItem"
            | "RadioButton"
            | "ScrollBar"
            | "Slider"
            | "Spinner"
            | "TabItem"
            | "TreeItem"
    )
}

fn is_relevant(control_type: &str, name: &str) -> bool {
    is_interactive(control_type)
        || (!name.trim().is_empty()
            && matches!(
                control_type,
                "Text"
                    | "Image"
                    | "Document"
                    | "Group"
                    | "Pane"
                    | "Custom"
                    | "Header"
                    | "HeaderItem"
                    | "DataItem"
                    | "TitleBar"
                    | "List"
                    | "Menu"
                    | "MenuBar"
                    | "ProgressBar"
                    | "StatusBar"
                    | "Tab"
                    | "Table"
                    | "ToolBar"
                    | "ToolTip"
                    | "Tree"
                    | "Window"
            ))
}

fn distance_to_cursor(rect: Rect, cursor: Point) -> u64 {
    let nearest_x = cursor.x.clamp(rect.x, rect.x.saturating_add(rect.width));
    let nearest_y = cursor.y.clamp(rect.y, rect.y.saturating_add(rect.height));
    let dx = (nearest_x as i64 - cursor.x as i64).unsigned_abs();
    let dy = (nearest_y as i64 - cursor.y as i64).unsigned_abs();
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}

pub(crate) fn prune_ui(
    raw_elements: impl IntoIterator<Item = RawUiElement>,
    cursor: Point,
    monitor: MonitorGeometry,
    walk_truncated: bool,
) -> PrunedUi {
    let mut candidates = Vec::new();
    let mut secure_input = false;
    let mut omitted = walk_truncated;
    let mut inspected = 0usize;

    for raw in raw_elements {
        inspected += 1;
        if inspected > MAX_ELEMENTS * 4 {
            omitted = true;
            break;
        }
        if raw.is_password {
            secure_input = true;
        }

        let rect = if raw.is_password {
            clip_to_monitor(raw.rect, monitor)
                .unwrap_or_else(|| Rect::new(cursor.x, cursor.y, 1, 1))
        } else {
            if raw.offscreen {
                omitted = true;
                continue;
            }
            let Some(rect) = clip_to_monitor(raw.rect, monitor) else {
                omitted = true;
                continue;
            };
            if !is_relevant(&raw.control_type, &raw.name) {
                continue;
            }
            rect
        };

        let distance = if raw.is_password {
            0
        } else {
            distance_to_cursor(rect, cursor)
        };
        candidates.push((distance, rect, raw));
    }

    candidates.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.area().cmp(&right.1.area()))
            .then_with(|| left.2.name.cmp(&right.2.name))
    });

    let mut elements = Vec::with_capacity(candidates.len().min(MAX_ELEMENTS));
    let mut runtime_ids = BTreeMap::new();
    for (_, rect, raw) in candidates {
        if elements.len() == MAX_ELEMENTS {
            omitted = true;
            break;
        }
        let id = format!("e{}", elements.len() + 1);
        if let Some(runtime_id) = &raw.runtime_id {
            runtime_ids.insert(id.clone(), runtime_id.clone());
        }
        elements.push(UiElement {
            id,
            control_type: raw.control_type,
            name: if raw.is_password {
                "Private field".to_owned()
            } else {
                raw.name
            },
            rect,
            enabled: raw.enabled,
            value: if raw.is_password { None } else { raw.value },
            automation_id: if raw.is_password {
                None
            } else {
                raw.automation_id
            },
            is_password: raw.is_password,
            focused: raw.focused,
            private: raw.is_password,
        });
    }

    PrunedUi {
        elements,
        runtime_ids,
        secure_input,
        truncated: omitted,
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_ELEMENTS, RawUiElement, prune_ui};
    use awaaz_core_types::target::{MonitorGeometry, Point, Rect};

    fn monitor() -> MonitorGeometry {
        MonitorGeometry {
            left: -100,
            top: 0,
            width: 200,
            height: 200,
            scale: 1.0,
        }
    }

    fn element(control_type: &str, name: &str, x: i32) -> RawUiElement {
        RawUiElement {
            process_id: 1,
            control_type: control_type.to_owned(),
            name: name.to_owned(),
            rect: Rect::new(x, 0, 20, 20),
            enabled: true,
            offscreen: false,
            value: None,
            automation_id: None,
            is_password: false,
            focused: false,
            runtime_id: Some(vec![42, x]),
        }
    }

    #[test]
    fn sorts_visible_elements_by_cursor_distance_and_clips_geometry() {
        let pruned = prune_ui(
            [
                element("Button", "Far", 80),
                element("Button", "Near", 10),
                element("Button", "Clipped", -110),
            ],
            Point { x: 0, y: 10 },
            monitor(),
            false,
        );
        assert_eq!(pruned.elements[0].name, "Near");
        assert_eq!(pruned.elements[1].name, "Far");
        assert_eq!(pruned.elements[2].rect.x, -100);
        assert!(!pruned.truncated);
        assert_eq!(pruned.runtime_ids.get("e1"), Some(&vec![42, 10]));
    }

    #[test]
    fn private_elements_are_blank_and_trigger_secure_input() {
        let mut password = element("Edit", "Password", 0);
        password.is_password = true;
        password.value = Some("do-not-keep".to_owned());
        password.automation_id = Some("secret-field".to_owned());
        let pruned = prune_ui([password], Point { x: 0, y: 10 }, monitor(), false);
        assert!(pruned.secure_input);
        assert!(pruned.elements[0].private);
        assert_eq!(pruned.elements[0].name, "Private field");
        assert!(pruned.elements[0].value.is_none());
        assert!(pruned.elements[0].automation_id.is_none());
    }

    #[test]
    fn caps_provider_elements_at_three_hundred() {
        let elements = (0..350)
            .map(|index| element("Button", &format!("Button {index}"), index % 180 - 90))
            .collect::<Vec<_>>();
        let pruned = prune_ui(elements, Point { x: 0, y: 10 }, monitor(), false);
        assert_eq!(pruned.elements.len(), MAX_ELEMENTS);
        assert!(pruned.truncated);
        assert!(pruned.elements.iter().all(|item| item.id.len() <= 16));
    }
}
