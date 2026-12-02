use crate::harness_source::DocumentKind;
use crate::theme;
use crate::widgets::add_ghost_button;
use egui::Ui;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::ops::Range;

/// Both the form and the raw editor edit the same draft.
pub(super) fn settings_form(ui: &mut Ui, kind: DocumentKind, text: &mut String) -> bool {
    match kind {
        DocumentKind::Profile => profile_form(ui, text).unwrap_or_else(|| {
            ui.label("無法辨識角色指令清單，請切換到「原始檔」編輯。");
            false
        }),
        DocumentKind::Skill => {
            let Some(field) = skill_field(text) else {
                ui.label("無法辨識這個技能的適用角色，請切換到「原始檔」編輯。");
                return false;
            };
            let mut roles = field.roles;
            theme::recessed_box(ui, 12).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.strong("適用角色");
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut roles[0], "開發（coding）");
                    ui.checkbox(&mut roles[1], "研究（research）");
                });
            });
            if roles == field.roles {
                return false;
            }
            field.update(text, roles);
            true
        }
        DocumentKind::Instruction => false,
    }
}

#[derive(Deserialize)]
struct Profile<'a> {
    #[serde(borrow)]
    roles: BTreeMap<String, Role<'a>>,
}

#[derive(Deserialize)]
struct Role<'a> {
    #[serde(borrow)]
    instructions: &'a RawValue,
}

struct Paths {
    span: Range<usize>,
    items: Vec<(Range<usize>, String)>,
}

fn span(whole: &str, part: &str) -> Range<usize> {
    // Every caller passes a borrowed subslice from the same input buffer.
    let start = part.as_ptr() as usize - whole.as_ptr() as usize;
    start..start + part.len()
}

fn profile_lists(text: &str) -> Option<Vec<(String, Paths)>> {
    let profile: Profile = serde_json::from_str(text).ok()?;
    if profile.roles.is_empty() {
        return None;
    }
    profile
        .roles
        .into_iter()
        .map(|(name, role)| {
            let list = role.instructions.get();
            let values: Vec<&RawValue> = serde_json::from_str(list).ok()?;
            let items = values
                .into_iter()
                .map(|value| {
                    Some((
                        span(text, value.get()),
                        serde_json::from_str::<String>(value.get()).ok()?,
                    ))
                })
                .collect::<Option<_>>()?;
            Some((
                name,
                Paths {
                    span: span(text, list),
                    items,
                },
            ))
        })
        .collect()
}

enum Edit {
    Set(usize, String),
    Add,
    Remove(usize),
    Move(usize, usize),
}

fn profile_form(ui: &mut Ui, text: &mut String) -> Option<bool> {
    let lists = profile_lists(text)?;
    let mut pending = None;
    for (name, list) in lists {
        let mut edit = None;
        ui.push_id(&name, |ui| {
            theme::recessed_box(ui, 12).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.strong(format!("{name} 角色指令"));
                for (index, (_, path)) in list.items.iter().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.horizontal(|ui| {
                            let mut value = path.clone();
                            let width = (ui.available_width() - 126.0).max(80.0);
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut value)
                                        .desired_width(width)
                                        .hint_text("來源內的指令檔相對路徑"),
                                )
                                .changed()
                            {
                                edit = Some(Edit::Set(index, value));
                            }
                            if ui
                                .add_enabled(index > 0, egui::Button::new("↑"))
                                .on_hover_text("上移")
                                .clicked()
                            {
                                edit = Some(Edit::Move(index, index - 1));
                            }
                            if ui
                                .add_enabled(index + 1 < list.items.len(), egui::Button::new("↓"))
                                .on_hover_text("下移")
                                .clicked()
                            {
                                edit = Some(Edit::Move(index, index + 1));
                            }
                            if add_ghost_button(ui, "移除", ui.visuals().error_fg_color).clicked() {
                                edit = Some(Edit::Remove(index));
                            }
                        })
                    });
                }
                if ui.button("加入指令檔").clicked() {
                    edit = Some(Edit::Add);
                }
            });
        });
        if pending.is_none() {
            pending = edit.map(|edit| (list, edit));
        }
    }
    if let Some((list, edit)) = pending {
        list.apply(text, edit);
        return Some(true);
    }
    Some(false)
}

impl Paths {
    fn apply(&self, text: &mut String, edit: Edit) {
        let items = &self.items;
        match edit {
            Edit::Set(i, value) => {
                let json = serde_json::Value::String(value).to_string();
                text.replace_range(items[i].0.clone(), &json);
            }
            Edit::Move(a, b) => {
                let (first, last) = if a < b { (a, b) } else { (b, a) };
                let left = items[first].0.clone();
                let right = items[last].0.clone();
                let old_left = text[left.clone()].to_owned();
                let old_right = text[right.clone()].to_owned();
                text.replace_range(right, &old_left);
                text.replace_range(left, &old_right);
            }
            Edit::Remove(i) => {
                let token = &items[i].0;
                let range = if i > 0 {
                    items[i - 1].0.end..token.end
                } else if items.len() > 1 {
                    token.start..items[1].0.start
                } else {
                    token.clone()
                };
                text.replace_range(range, "");
            }
            Edit::Add => {
                if let Some((last, _)) = items.last() {
                    let separator = if items.len() >= 2 {
                        text[items[items.len() - 2].0.end..last.start].to_owned()
                    } else {
                        let whitespace = &text[self.span.start + 1..last.start];
                        if whitespace.contains('\n') {
                            format!(",{whitespace}")
                        } else {
                            ", ".to_owned()
                        }
                    };
                    text.insert_str(last.end, &format!("{separator}\"\""));
                } else {
                    text.insert_str(self.span.start + 1, "\"\"");
                }
            }
        }
    }
}

const ROLE_NAMES: [&str; 2] = ["coding", "research"];

struct RoleField {
    range: Range<usize>,
    roles: [bool; 2],
    // From immediately after the mapping colon to the first list item's value.
    // None denotes an existing one-line flow list.
    block_prefix: Option<String>,
    block_separator: String,
}

impl RoleField {
    fn update(self, text: &mut String, roles: [bool; 2]) {
        let names: Vec<_> = ROLE_NAMES
            .into_iter()
            .zip(roles)
            .filter_map(|(name, enabled)| enabled.then_some(name))
            .collect();
        let value = match self.block_prefix {
            Some(prefix) if !names.is_empty() => {
                format!("{prefix}{}", names.join(&self.block_separator))
            }
            Some(_) => " []".into(),
            None => format!("[{}]", names.join(", ")),
        };
        text.replace_range(self.range, &value);
    }
}

fn key_name(key: &str) -> &str {
    let key = key.trim();
    key.strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| key.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(key)
}

fn add_role(roles: &mut [bool; 2], value: &str) -> Option<()> {
    let name = key_name(value);
    let index = ROLE_NAMES.iter().position(|&role| role == name)?;
    if roles[index] {
        return None;
    }
    roles[index] = true;
    Some(())
}

fn flow_field(text: &str, value: &str) -> Option<RoleField> {
    let value = value.trim();
    let list = value.strip_prefix('[')?.strip_suffix(']')?.trim();
    let mut roles = [false; 2];
    if !list.is_empty() {
        for item in list.strip_suffix(',').unwrap_or(list).split(',') {
            add_role(&mut roles, item)?;
        }
    }
    Some(RoleField {
        range: span(text, value),
        roles,
        block_prefix: None,
        block_separator: String::new(),
    })
}

fn clean_line(line: &str) -> &str {
    // The supported subset excludes quotes containing YAML comments in these fields.
    let body = line.trim_end();
    if body.trim_start().starts_with('#') {
        return "";
    }
    body.split_once(" #")
        .map_or(body, |(value, _)| value.trim_end())
}

/// Only recognize unambiguous frontmatter shapes accepted by the harness catalog.
/// Leave aliases, nested flow structures and commented block items to the raw editor.
fn skill_field(text: &str) -> Option<RoleField> {
    let mut lines = text.strip_prefix('\u{feff}').unwrap_or(text).lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut front = Vec::new();
    loop {
        let line = lines.next()?;
        if line.trim() == "---" {
            break;
        }
        front.push(line);
    }
    let mut definitions = front.iter().enumerate().filter_map(|(i, &line)| {
        if line.starts_with(char::is_whitespace) {
            return None;
        }
        let (key, value) = clean_line(line).split_once(':')?;
        (key_name(key) == "metadata").then_some((i, value.trim()))
    });
    let (start, inline) = definitions.next()?;
    if definitions.next().is_some() {
        return None;
    }
    let following = &front[start + 1..];
    let end = following
        .iter()
        .position(|line| !clean_line(line).is_empty() && !line.starts_with(char::is_whitespace))
        .unwrap_or(following.len());
    let children = &following[..end];
    if !inline.is_empty() {
        if children.iter().any(|line| !clean_line(line).is_empty()) {
            return None;
        }
        return inline_metadata(text, inline);
    }
    block_metadata(text, children)
}

fn inline_metadata(text: &str, inline: &str) -> Option<RoleField> {
    let mapping = inline.strip_prefix('{')?.strip_suffix('}')?.trim();
    let mut rest = mapping;
    let mut field = None;
    while !rest.trim().is_empty() {
        let (key, tail) = rest.split_once(':')?;
        let key = key_name(key);
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        let tail = tail.trim_start();
        let end = if tail.starts_with('[') {
            tail.find(']')? + 1
        } else {
            tail.find(',').unwrap_or(tail.len())
        };
        let value = tail[..end].trim();
        if key == "harness_roles" {
            if field.is_some() {
                return None;
            }
            field = Some(flow_field(text, value)?);
        } else if value.is_empty()
            || !value
                .chars()
                .all(|c| c.is_alphanumeric() || " _-./".contains(c))
        {
            return None;
        }
        let remaining = tail[end..].trim();
        if remaining.is_empty() {
            break;
        }
        rest = remaining.strip_prefix(',')?;
    }
    field
}

fn block_metadata(text: &str, lines: &[&str]) -> Option<RoleField> {
    let first = lines
        .iter()
        .map(|line| clean_line(line))
        .find(|line| !line.is_empty())?;
    let indent = first.len() - first.trim_start_matches(' ').len();
    if indent == 0 {
        return None;
    }
    let mut target = None;
    for (index, line) in lines.iter().enumerate() {
        let clean = clean_line(line);
        if clean.is_empty() {
            continue;
        }
        let key_line = clean.trim_start_matches(' ');
        let level = clean.len() - key_line.len();
        if level < indent || key_line.starts_with('\t') {
            return None;
        }
        if level == indent && !key_line.starts_with('-') {
            let (key, value) = key_line.split_once(':')?;
            if key_name(key) == "<<" {
                return None;
            }
            if key_name(key) == "harness_roles" {
                if target.is_some() {
                    return None;
                }
                target = Some((index, value));
            }
        }
    }
    let (index, value) = target?;
    let mut child_lines = Vec::new();
    for &line in &lines[index + 1..] {
        let clean = clean_line(line);
        if clean.is_empty() {
            child_lines.push(line);
            continue;
        }
        let body = clean.trim_start_matches(' ');
        if clean.len() - body.len() == indent && !body.starts_with('-') {
            break;
        }
        child_lines.push(line);
    }
    // Leave trailing blank lines/comments byte-for-byte, outside the editable field.
    while child_lines
        .last()
        .is_some_and(|line| clean_line(line).is_empty())
    {
        child_lines.pop();
    }
    if !value.trim().is_empty() {
        return if child_lines.is_empty() {
            flow_field(text, value)
        } else {
            None
        };
    }
    if clean_line(lines[index]) != lines[index].trim_end() {
        return None;
    }
    let mut roles = [false; 2];
    let mut first_role = None;
    let mut last_end = None;
    let mut item_indent = None;
    for line in child_lines {
        let clean = clean_line(line);
        if clean != line.trim_end() {
            return None;
        }
        let item = clean.trim_start_matches(' ');
        let width = clean.len() - item.len();
        if item_indent.replace(width).is_some_and(|i| i != width) {
            return None;
        }
        let role = item.strip_prefix("- ")?.trim();
        add_role(&mut roles, role)?;
        let token = span(text, role);
        first_role.get_or_insert(token.start);
        last_end = Some(token.end);
    }
    let start = span(text, value).start;
    let prefix = &text[start..first_role?];
    let newline = prefix.find('\n')?;
    let line_start = if newline > 0 && prefix.as_bytes()[newline - 1] == b'\r' {
        newline - 1
    } else {
        newline
    };
    Some(RoleField {
        range: start..last_end?,
        roles,
        block_prefix: Some(prefix.to_owned()),
        block_separator: prefix[line_start..].to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit_paths(text: &mut String, edit: Edit) {
        let list = profile_lists(text)
            .unwrap()
            .into_iter()
            .find(|(name, _)| name == "coding")
            .unwrap()
            .1;
        list.apply(text, edit);
    }

    #[test]
    fn editing_one_role_keeps_later_roles_visible_in_that_frame() {
        let ctx = egui::Context::default();
        let mut text =
            r#"{"roles":{"coding":{"instructions":["a.md"]},"research":{"instructions":[]}}}"#
                .to_owned();
        let mut render = |events| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    profile_form(ui, &mut text);
                });
            })
        };
        let initial = render(vec![]);
        let pos = initial
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.job.text == "a.md" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap();
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        render(vec![
            egui::Event::PointerMoved(pos),
            click(true),
            click(false),
        ]);
        let edited = render(vec![egui::Event::Text("X".into())]);
        assert!(text.contains('X'));
        assert!(edited.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.job.text == "research 角色指令")));
    }

    #[test]
    fn profile_updates_only_requested_tokens_and_keeps_array_style() {
        let header = "{\r\n  \"extra\": \"a.md\", \"roles\": {\"other\": {\"instructions\": [\"a.md\"]},\r\n\"coding\": {\"instructions\": [\r\n    ";
        let tail = "\r\n  ], \"other\":3} }\r\n}\r\n";
        let make = |paths: &str| format!("{header}{paths}{tail}");
        let mut text = make("\"a.md\",\r\n    \"b.md\"");
        edit_paths(&mut text, Edit::Set(0, "繁體 \".md".into()));
        assert_eq!(text, make("\"繁體 \\\".md\",\r\n    \"b.md\""));
        edit_paths(&mut text, Edit::Move(0, 1));
        assert_eq!(text, make("\"b.md\",\r\n    \"繁體 \\\".md\""));
        edit_paths(&mut text, Edit::Remove(0));
        assert_eq!(text, make("\"繁體 \\\".md\""));
        edit_paths(&mut text, Edit::Add);
        assert_eq!(text, make("\"繁體 \\\".md\",\r\n    \"\""));
        edit_paths(&mut text, Edit::Remove(1));
        edit_paths(&mut text, Edit::Remove(0));
        assert_eq!(text, make(""));
        edit_paths(&mut text, Edit::Add);
        assert_eq!(profile_lists(&text).unwrap()[0].1.items[0].1, "");
    }

    #[test]
    fn inline_and_block_mapping_replace_only_the_role_value() {
        for original in [
            "---\nmetadata: {category: core-base, harness_roles: [coding], rank: five}\n---\n[coding]",
            "---\r\nmetadata:\r\n  category: core-base\r\n  harness_roles: [coding] # 系統用途\r\n---\r\n[coding]",
        ] {
            let mut text = original.to_owned();
            let field = skill_field(&text).unwrap();
            assert_eq!(field.roles, [true, false]);
            field.update(&mut text, [true, true]);
            assert_eq!(text, original.replacen("[coding]", "[coding, research]", 1));
        }
    }

    #[test]
    fn preserves_block_list_style_and_uses_flow_empty_list_for_opt_out() {
        let start = "---\r\nmetadata:\r\n  harness_roles:";
        let rest = "\r\n  # category comment\r\n  category: test\r\n---\r\n本文\r\n";
        let mut text = format!("{start}\r\n    - coding{rest}");
        let field = skill_field(&text).unwrap();
        field.update(&mut text, [true, true]);
        assert_eq!(
            text,
            format!("{start}\r\n    - coding\r\n    - research{rest}")
        );
        skill_field(&text)
            .unwrap()
            .update(&mut text, [false, false]);
        assert_eq!(text, format!("{start} []{rest}"));
        assert_eq!(skill_field(&text).unwrap().roles, [false, false]);
    }

    #[test]
    fn ambiguous_metadata_or_unsupported_role_values_fall_back_to_raw() {
        for front in [
            "metadata: {category: 'example, harness_roles: [coding]'}",
            "metadata: {harness_roles: [coding], harness_roles: [research]}",
            "metadata: {harness_roles: [future]}",
            "metadata: {harness_roles: [coding, coding]}",
            "metadata: {harness_roles: [coding]}\nmetadata: {}",
            "description: |\n  metadata: {harness_roles: [coding]}",
            "metadata:\n  harness_roles:\n    - coding # 保留註解",
            "metadata:\n  harness_roles:\n    - coding\n     - research",
            "metadata:\n  harness_roles: &shared [coding]",
        ] {
            assert!(
                skill_field(&format!("---\n{front}\n---\n")).is_none(),
                "{front}"
            );
        }
    }
}
