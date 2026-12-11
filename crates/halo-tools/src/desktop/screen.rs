//! Reading a window through UI Automation: its controls as an indented outline, each with a
//! reference (`e12`) that `click`, `set_value` and `type_text` can use.

use std::collections::HashMap;
use std::fmt::Write as _;

use serde_json::{Value, json};
use uiautomation::UIElement;
use uiautomation::patterns::{
    UIExpandCollapsePattern, UIInvokePattern, UISelectionItemPattern, UITogglePattern, UIValuePattern,
};
use uiautomation::types::{ControlType, Handle, TreeScope, UIProperty};

use super::cursor::{self, Action as CursorAction, Pointer as CursorPointer};
use super::win::{self, Button, WinInfo};
use super::worker::{ELEMENTS, ElementInfo, State};
use crate::ToolError;
use crate::util::clip;

/// Longest value shown per control (a document's text, a field's content).
const MAX_VALUE_BYTES: usize = 1500;

pub fn snapshot(state: &mut State, window: &WinInfo, max_elements: usize) -> Result<Value, ToolError> {
    let fail = |e: uiautomation::Error| ToolError(format!("could not read the window: {e}"));
    let automation = state.automation()?;
    let root = automation.element_from_handle(Handle::from(window.hwnd)).map_err(fail)?;
    let cache = automation.create_cache_request().map_err(fail)?;
    for property in [
        UIProperty::Name,
        UIProperty::ControlType,
        UIProperty::BoundingRectangle,
        UIProperty::IsEnabled,
        UIProperty::HasKeyboardFocus,
        UIProperty::ValueValue,
        UIProperty::IsOffscreen,
        UIProperty::IsPassword,
    ] {
        cache.add_property(property).map_err(fail)?;
    }
    cache.set_tree_scope(TreeScope::Subtree).map_err(fail)?;
    let view = automation.get_control_view_walker().map_err(fail)?.get_condition().map_err(fail)?;
    cache.set_tree_filter(view).map_err(fail)?;
    // One round trip for the whole tree, instead of one per control.
    let root = root.build_updated_cache(&cache).map_err(fail)?;

    let mut outline =
        Outline { text: String::new(), shown: 0, max: max_elements, elements: HashMap::new(), cut: false };
    for child in root.get_cached_children().unwrap_or_default() {
        outline.visit(&child, 0);
    }
    let infos: HashMap<String, ElementInfo> = outline
        .elements
        .iter()
        .map(|(reference, element)| {
            let info = ElementInfo {
                name: element.get_cached_name().unwrap_or_default(),
                control: control_name(element),
                app: window.process.clone(),
                title: window.title.clone(),
            };
            (reference.clone(), info)
        })
        .collect();
    *ELEMENTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(infos);
    state.elements = outline.elements;
    state.window = Some(window.clone());

    let mut result = window.to_json(win::foreground());
    result["controls"] = json!(outline.text);
    if outline.cut {
        result["note"] =
            json!(format!("only the first {} controls are shown; pass a larger max_controls to see more", outline.max));
    }
    if outline.shown == 0 {
        result["note"] = json!(
            "this window shows no readable controls (some apps and games draw everything themselves); use \
             click with x/y and press_keys instead"
        );
    }
    Ok(result)
}

fn control_name(element: &UIElement) -> String {
    element.get_cached_control_type().map(|t| format!("{t:?}")).unwrap_or_else(|_| "Control".into())
}

struct Outline {
    text: String,
    shown: usize,
    max: usize,
    elements: HashMap<String, UIElement>,
    cut: bool,
}

impl Outline {
    fn visit(&mut self, element: &UIElement, depth: usize) {
        if self.shown >= self.max {
            self.cut = true;
            return;
        }
        if element.is_cached_offscreen().unwrap_or(false) {
            return;
        }
        let name = element.get_cached_name().unwrap_or_default();
        let name = name.trim();
        let control = element.get_cached_control_type().ok();
        let password = element.is_cached_password().unwrap_or(false);
        let value = if password {
            String::new()
        } else {
            element
                .get_cached_property_value(UIProperty::ValueValue)
                .ok()
                .and_then(|v| v.get_string().ok())
                .unwrap_or_default()
        };
        // Unnamed layout containers add nothing: show their children one level up.
        let filler = name.is_empty()
            && value.is_empty()
            && matches!(
                control,
                Some(ControlType::Pane | ControlType::Group | ControlType::Custom | ControlType::Text) | None
            );
        let child_depth = if filler {
            depth
        } else {
            self.shown += 1;
            let reference = format!("e{}", self.shown);
            let _ = write!(self.text, "{}[{reference}] {}", "  ".repeat(depth), control_name(element));
            if !name.is_empty() {
                let _ = write!(self.text, " \"{}\"", one_line(name, 120));
            }
            if !value.is_empty() && value != name {
                let (value, _) = clip(&value, MAX_VALUE_BYTES);
                let _ = write!(self.text, " = \"{}\"", value.replace("\r\n", "\\n").replace(['\r', '\n'], "\\n"));
            }
            if password {
                self.text.push_str(" (password)");
            }
            if element.has_cached_keyboard_focus().unwrap_or(false) {
                self.text.push_str(" (focused)");
            }
            if !element.is_cached_enabled().unwrap_or(true) {
                self.text.push_str(" (disabled)");
            }
            self.text.push('\n');
            self.elements.insert(reference, element.clone());
            depth + 1
        };
        for child in element.get_cached_children().unwrap_or_default() {
            self.visit(&child, child_depth.min(30));
        }
    }
}

fn one_line(text: &str, max_chars: usize) -> String {
    let flat: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if flat.chars().count() > max_chars {
        format!("{}…", flat.chars().take(max_chars).collect::<String>())
    } else {
        flat
    }
}

fn element<'a>(state: &'a State, reference: &str) -> Result<&'a UIElement, ToolError> {
    state.elements.get(reference.trim()).ok_or_else(|| {
        ToolError(format!(
            "there is no control {reference} (references change with every screen call); call screen again"
        ))
    })
}

/// The window the last `screen` call read (where every reference lives), brought to the front.
/// Never the window that happens to be on top at the control's position: that may be another app.
fn focus_read_window(state: &State) -> Result<WinInfo, ToolError> {
    let read = state.window.as_ref().ok_or_else(|| ToolError("call screen first".into()))?;
    let window = win::info(read.hwnd)
        .ok_or_else(|| ToolError(format!("the window {:?} was closed; call screen again", read.title)))?;
    win::focus(window.hwnd)?;
    Ok(window)
}

/// Clicks a control: with the mouse at its center when it is on screen (what a person does),
/// otherwise through its UI Automation pattern.
pub fn click(state: &mut State, reference: &str, button: Button, count: u32) -> Result<Value, ToolError> {
    let element = element(state, reference)?.clone();
    let rect = element.get_bounding_rectangle().map_err(|e| ToolError(format!("the control is gone: {e}")))?;
    let visible = rect.get_width() > 0 && rect.get_height() > 0 && !element.is_offscreen().unwrap_or(false);
    if visible {
        let (x, y) = match element.get_clickable_point() {
            Ok(Some(point)) => (point.get_x(), point.get_y()),
            _ => ((rect.get_left() + rect.get_right()) / 2, (rect.get_top() + rect.get_bottom()) / 2),
        };
        let window = focus_read_window(state)?;
        // Its own popups and dialogs are fine; another app's window on top is not.
        match win::window_at(x, y) {
            Some(top) if top.pid == window.pid => {}
            Some(top) => {
                return Err(ToolError(format!(
                    "{:?} covers that control; move it away or minimize it, then try again",
                    top.title
                )));
            }
            None => return Err(ToolError("the control is not on the screen".into())),
        }
        let pointer = match control_name(&element).as_str() {
            "Hyperlink" => CursorPointer::Hand,
            "Edit" | "Document" => CursorPointer::Text,
            _ => CursorPointer::Arrow,
        };
        win::click_at_pointer(x, y, button, count, pointer)?;
        return Ok(json!({"clicked": reference, "x": x, "y": y, "how": "mouse"}));
    }
    if button != Button::Left {
        return Err(ToolError("the control is not visible on the screen; scroll to it first".into()));
    }
    let how = if let Ok(pattern) = element.get_pattern::<UIInvokePattern>() {
        pattern.invoke().map(|()| "invoke")
    } else if let Ok(pattern) = element.get_pattern::<UITogglePattern>() {
        pattern.toggle().map(|()| "toggle")
    } else if let Ok(pattern) = element.get_pattern::<UISelectionItemPattern>() {
        pattern.select().map(|()| "select")
    } else if let Ok(pattern) = element.get_pattern::<UIExpandCollapsePattern>() {
        pattern.expand().map(|()| "expand")
    } else {
        return Err(ToolError(
            "the control is not visible and cannot be clicked another way; scroll to it first".into(),
        ));
    };
    let how = how.map_err(|e| ToolError(format!("the click failed: {e}")))?;
    Ok(json!({"clicked": reference, "how": how}))
}

/// Sets a field's text directly (no typing).
pub fn set_value(state: &mut State, reference: &str, value: &str) -> Result<Value, ToolError> {
    let element = element(state, reference)?;
    let rect = element.get_bounding_rectangle().ok();
    let pattern = element
        .get_pattern::<UIValuePattern>()
        .map_err(|_| ToolError("this control has no settable value; click it and use type_text instead".into()))?;
    if pattern.is_readonly().unwrap_or(false) {
        return Err(ToolError("this control is read-only".into()));
    }
    if let Some(rect) = rect.filter(|rect| rect.get_width() > 0 && rect.get_height() > 0) {
        let from = win::cursor_position();
        let to = [(rect.get_left() + rect.get_right()) / 2, (rect.get_top() + rect.get_bottom()) / 2];
        let duration = cursor::move_to(from, to, CursorAction::Type, CursorPointer::Text);
        if cursor::overlay_ready() {
            std::thread::sleep(duration);
        }
    }
    pattern.set_value(value).map_err(|e| ToolError(format!("could not set the value: {e}")))?;
    cursor::ping();
    Ok(json!({"set": reference}))
}

/// Puts the keyboard focus on a control (for `type_text` with a reference).
pub fn focus(state: &mut State, reference: &str) -> Result<WinInfo, ToolError> {
    let element = element(state, reference)?.clone();
    let window = focus_read_window(state)?;
    if let Ok(rect) = element.get_bounding_rectangle()
        && rect.get_width() > 0
        && rect.get_height() > 0
    {
        let from = win::cursor_position();
        let to = [(rect.get_left() + rect.get_right()) / 2, (rect.get_top() + rect.get_bottom()) / 2];
        let duration = cursor::move_to(from, to, CursorAction::Type, CursorPointer::Text);
        if cursor::overlay_ready() {
            std::thread::sleep(duration);
        }
    }
    element.set_focus().map_err(|e| ToolError(format!("could not focus {reference}: {e}")))?;
    Ok(window)
}
