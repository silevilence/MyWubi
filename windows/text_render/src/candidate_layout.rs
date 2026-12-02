//! Measured candidate layout; the same rectangles drive drawing and hit testing.
use crate::candidate_data::CandidateData;
use crate::{coverage::expression_layout, TextLayout, TextSpan, TextSystem};
use core_engine::{candidates::ExpressionPhase, expressions::ExpressionKind};
use windows::core::Result;

pub struct Block {
    pub layout: TextLayout,
    pub x: f32,
    pub y: f32,
    pub color: u32,
    pub background: Option<u32>,
    pub id: Option<usize>,
}

pub struct Scene {
    pub blocks: Vec<Block>,
    pub width: f32,
    pub height: f32,
    pub vertical: bool,
}

pub fn foreground(background: u32) -> u32 {
    let [_, r, g, b] = background.to_be_bytes();
    if u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 < 128_000 {
        0xfffafafa
    } else {
        0xff202020
    }
}

impl Scene {
    pub fn build(
        system: &mut TextSystem,
        data: &CandidateData,
        size: f32,
        max_width: f32,
    ) -> Result<Self> {
        let parameters = data.theme.parameters.as_deref();
        let dip = size / (f32::from(data.theme.font_size) * 96.0 / 72.0).max(1.0);
        let density = parameters.map_or(0.0, |p| {
            if p.text("density") == "comfortable" {
                4.0 * dip
            } else {
                0.0
            }
        });
        let image_insets = |role: &str| {
            data.theme
                .images
                .get(role)
                .map_or([0.0; 4], |i| i.image.style.content.map(|v| v as f32 * dip))
        };
        let background_insets = image_insets("background");
        let selected_insets = image_insets("selected");
        let pad = parameters
            .map_or((size * 0.4).ceil().max(6.0), |p| {
                p.number("padding_x") * dip + density
            })
            .max(2.0);
        let gap = parameters
            .map_or(pad, |p| p.number("padding_y") * dip + density)
            .max(2.0)
            .max(selected_insets[1] + selected_insets[3]);
        let spacing = pad.max(selected_insets[0] + selected_insets[2]);
        let left = pad.max(background_insets[0]).max(selected_insets[0]);
        let right = pad.max(background_insets[2]).max(selected_insets[2]).max(
            crate::skin_images::portrait_width(&data.theme.images, max_width, dip),
        );
        // On a narrow monitor, leave room for the candidate before allocating artwork margins.
        let inset_budget = (max_width - size * 2.0 - 6.0).max(0.0);
        let inset_scale = (inset_budget / (left + right)).min(1.0);
        let (left, right) = (left * inset_scale, right * inset_scale);
        let top = gap.max(background_insets[1]);
        let bottom = gap.max(background_insets[3]);
        let font = parameters.map_or("Segoe UI", |p| p.text("font_family"));
        let content_width = (max_width - left - right - 6.0).max(1.0);
        let color = parameters.map_or_else(
            || foreground(data.theme.background_color),
            |p| p.color("text"),
        );
        let mut scene = Self {
            blocks: Vec::new(),
            width: 200.0_f32.min(max_width),
            height: top,
            vertical: false,
        };
        let mut header = Vec::new();
        let layout = parameters.map_or("auto", |p| p.text("layout"));
        let menu = data.mode == core_engine::InputMode::Menu;
        let ordinary_row = layout != "vertical"
            && !data.spelling.is_empty()
            && data.expression.is_none()
            && data.notices.is_empty()
            && !menu
            && data.controls.iter().all(|c| {
                matches!(
                    c.id,
                    crate::candidate_data::PREVIOUS_PAGE | crate::candidate_data::NEXT_PAGE
                )
            });
        let inline_pages = ordinary_row || menu;
        if let Some(query) = &data.expression {
            header.push(format!(
                "{} · {}",
                data.mode.label(),
                if query.phase == ExpressionPhase::Editing {
                    if query.input == core_engine::candidates::ExpressionInput::Literal {
                        "字面别名"
                    } else {
                        "主码表组词"
                    }
                } else {
                    "选择结果"
                }
            ));
            header.push(format!(
                "关键词：{}",
                if query.text.is_empty() {
                    "（尚未选词）"
                } else {
                    &query.text
                }
            ));
            if !data.spelling.is_empty() {
                header.push(format!("编码：{}", data.spelling));
            }
            if let Some(message) = &query.message {
                header.push(message.clone());
            }
        } else if inline_pages {
            // The spelling shares its row with page navigation below.
        } else if !data.spelling.is_empty() {
            header.push(data.spelling.clone());
        } else if !data.mode.label().is_empty() {
            header.push(data.mode.label().to_owned());
        }
        for line in header {
            let layout = system.layout(&line, font, size, content_width)?;
            scene.push(
                Block {
                    layout,
                    x: left,
                    y: scene.height,
                    color: data.theme.primary_color,
                    background: None,
                    id: None,
                },
                right,
                gap,
            );
        }
        let mut items = Vec::new();
        for (index, item) in data.items.iter().enumerate() {
            let family = if item.expression_kind == Some(ExpressionKind::Emoji) {
                "Segoe UI Emoji"
            } else {
                font
            };
            let (family, fallback) = if let Some(kind) = item.expression_kind {
                match expression_layout(
                    system,
                    &item.text,
                    family,
                    size,
                    100_000.0,
                    kind == ExpressionKind::Emoji,
                )? {
                    Some((supported, _)) => (supported, false),
                    None => (family, true),
                }
            } else {
                (family, false)
            };
            let text = if fallback {
                let codes = item
                    .text
                    .chars()
                    .map(|c| format!("U+{:04X}", c as u32))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("{}[{} · 字体不支持：{}]", item.label, item.hint, codes)
            } else {
                format!(
                    "{}{}{}{}",
                    item.label,
                    item.text,
                    if item.hint.is_empty() { "" } else { "  " },
                    item.hint
                )
            };
            let highlighted = index == data.highlighted && !item.disabled;
            let mut spans = Vec::new();
            if let Some(p) = parameters {
                let selected = |normal: &str, selected: &str| {
                    p.color(if item.disabled {
                        "disabled"
                    } else if highlighted {
                        selected
                    } else {
                        normal
                    })
                };
                spans.push(TextSpan {
                    start: 0,
                    length: text.encode_utf16().count() as u32,
                    color: selected("text", "selected_text"),
                    size,
                });
                if !fallback {
                    let label_len = item.label.encode_utf16().count() as u32;
                    spans.push(TextSpan {
                        start: 0,
                        length: label_len,
                        color: selected("label", "selected_text"),
                        size,
                    });
                    if !item.hint.is_empty() {
                        let start = label_len + item.text.encode_utf16().count() as u32 + 2;
                        spans.push(TextSpan {
                            start,
                            length: item.hint.encode_utf16().count() as u32,
                            color: selected("hint", "selected_hint"),
                            size: p.number("hint_size") * dip * 96.0 / 72.0,
                        });
                    }
                }
            }
            let layout = system.layout_styled(
                &text,
                if fallback { "Segoe UI" } else { family },
                size,
                if ordinary_row {
                    100_000.0
                } else {
                    content_width
                },
                &spans,
            )?;
            items.push(Block {
                layout,
                x: 0.0,
                y: 0.0,
                color: if highlighted {
                    foreground(data.theme.highlight_color)
                } else if item.disabled {
                    if color == 0xfffafafa {
                        0xffaaaaaa
                    } else {
                        0xff666666
                    }
                } else {
                    color
                },
                background: highlighted.then_some(data.theme.highlight_color),
                id: if item.disabled {
                    None
                } else {
                    data.selection_ids.get(index).copied()
                },
            });
        }
        let total = items
            .iter()
            .map(|item| item.layout.width + spacing)
            .sum::<f32>();
        if inline_pages {
            let mut navigation = Vec::new();
            if data.total_pages > 1 {
                for control in &data.controls {
                    let text = if control.id == crate::candidate_data::PREVIOUS_PAGE {
                        "◀"
                    } else {
                        "▶"
                    };
                    navigation.push((
                        system.single_line(text, font, size, content_width / 6.0)?,
                        Some(control.id),
                    ));
                }
                let page = format!("{}/{}", data.page + 1, data.total_pages);
                navigation.push((
                    system.single_line(&page, font, size, content_width / 4.0)?,
                    None,
                ));
            }
            let nav_gap = spacing.min(content_width / 16.0);
            let nav_width: f32 = navigation.iter().map(|(l, _)| l.width + nav_gap).sum();
            let spelling = system.single_line(
                if data.spelling.is_empty() {
                    data.mode.label()
                } else {
                    &data.spelling
                },
                font,
                size,
                (content_width - nav_width).max(1.0),
            )?;
            let mut x = left + spelling.width;
            let header_height = system.layout("中Ag▶", font, size, 1000.0)?.height;
            scene.blocks.push(Block {
                layout: spelling,
                x: left,
                y: top,
                color: data.theme.primary_color,
                background: None,
                id: None,
            });
            for (layout, id) in navigation {
                x += nav_gap;
                let width = layout.width;
                scene.blocks.push(Block {
                    layout,
                    x,
                    y: top,
                    color,
                    background: None,
                    id,
                });
                x += width;
            }
            scene.width = scene.width.max(x + right);
            scene.height = top + header_height + gap;
        }
        if ordinary_row {
            let count = items.len().max(1) as f32;
            let spacing = spacing.min(content_width / (2.0 * count));
            let budget = (content_width - (count - 1.0) * spacing).max(1.0);
            // Let short words use their natural width, sharing the rest among longer words.
            let mut widths: Vec<f32> = items.iter().map(|b| b.layout.width).collect();
            widths.sort_by(f32::total_cmp);
            let mut remaining = budget;
            let mut cap = budget;
            for (i, width) in widths.iter().enumerate() {
                cap = remaining / (widths.len() - i) as f32;
                if *width >= cap {
                    break;
                }
                remaining -= width;
            }
            let row_y = scene.height;
            let hint_size = parameters.map_or(size, |p| p.number("hint_size") * dip * 96.0 / 72.0);
            let row_height = system
                .layout("中Ag", font, size.max(hint_size), 1000.0)?
                .height;
            let mut x = left;
            for mut block in items {
                block.layout = system.fit_single_line(block.layout, cap.max(1.0))?;
                block.x = x;
                block.y = row_y;
                scene.width = scene.width.max(x + block.layout.width + right);
                x += block.layout.width + spacing;
                scene.blocks.push(block);
            }
            scene.width = scene.width.min(max_width).ceil();
            scene.height = (row_y + row_height + bottom).ceil();
            return Ok(scene);
        }
        scene.vertical = layout == "vertical" || (layout == "auto" && total > content_width);
        if scene.vertical {
            for mut block in items {
                block.x = left;
                block.y = scene.height;
                scene.push(block, right, gap);
            }
        } else if !items.is_empty() {
            let mut x = left;
            let mut height = 0.0_f32;
            for mut block in items {
                block.x = x;
                block.y = scene.height;
                if x > left && x + block.layout.width > max_width - right {
                    scene.height += height + gap;
                    x = left;
                    height = 0.0;
                    block.x = x;
                    block.y = scene.height;
                }
                scene.width = scene.width.max(x + block.layout.width + right);
                x += block.layout.width + spacing;
                height = height.max(block.layout.height);
                scene.blocks.push(block);
            }
            scene.height += height + gap;
        }
        for notice in &data.notices {
            let layout = system.layout(notice, font, size, content_width)?;
            scene.push(
                Block {
                    layout,
                    x: left,
                    y: scene.height,
                    color: parameters.map_or(color, |p| p.color("status")),
                    background: None,
                    id: None,
                },
                right,
                gap,
            );
        }
        if !inline_pages && data.total_pages > 1 {
            let layout = system.layout(
                &format!("第 {} / {} 页", data.page + 1, data.total_pages),
                "Segoe UI",
                size,
                content_width,
            )?;
            scene.push(
                Block {
                    layout,
                    x: left,
                    y: scene.height,
                    color: parameters.map_or(color, |p| p.color("status")),
                    background: None,
                    id: None,
                },
                right,
                gap,
            );
        }
        let mut x = left;
        let mut row_height = 0.0_f32;
        for control in &data.controls {
            if inline_pages
                && matches!(
                    control.id,
                    crate::candidate_data::PREVIOUS_PAGE | crate::candidate_data::NEXT_PAGE
                )
            {
                continue;
            }
            let layout = system.layout(
                &format!("[ {} ]", control.label),
                "Segoe UI",
                size,
                content_width,
            )?;
            if x > left && x + layout.width + right > max_width {
                scene.height += row_height + gap;
                x = left;
                row_height = 0.0;
            }
            let width = layout.width;
            row_height = row_height.max(layout.height);
            scene.blocks.push(Block {
                layout,
                x,
                y: scene.height,
                color,
                background: data
                    .rank_menu
                    .filter(|menu| {
                        control.id
                            == crate::candidate_data::RANK_SLOT + (menu.rank - menu.page_start())
                    })
                    .map(|_| data.theme.highlight_color),
                id: Some(control.id),
            });
            scene.width = scene.width.max(x + width + right);
            x += width + spacing;
        }
        if !data.controls.is_empty() {
            scene.height += row_height + gap;
        }
        if !scene.blocks.is_empty() {
            scene.height -= gap;
        }
        scene.height += bottom;
        scene.width = scene.width.min(max_width).ceil();
        scene.height = scene.height.ceil();
        Ok(scene)
    }

    fn push(&mut self, block: Block, horizontal_gap: f32, vertical_gap: f32) {
        self.height = block.y + block.layout.height + vertical_gap;
        self.width = self
            .width
            .max(block.x + block.layout.width + horizontal_gap);
        self.blocks.push(block);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::candidate_data::CandidateItem;

    #[test]
    fn mode_chooser_keeps_page_navigation_in_the_header_with_disabled_options() {
        use crate::candidate_data::{CandidateControl, NEXT_PAGE};
        let mut system = TextSystem::new().unwrap();
        let data = CandidateData {
            mode: core_engine::InputMode::Menu,
            total_pages: 3,
            controls: vec![CandidateControl {
                id: NEXT_PAGE,
                label: "下一页".into(),
            }],
            notices: vec!["临时拼音：未配置码表".into()],
            ..Default::default()
        };
        let scene = Scene::build(&mut system, &data, 19.0, 360.0).unwrap();
        let navigation: Vec<_> = scene
            .blocks
            .iter()
            .filter(|b| b.id == Some(NEXT_PAGE))
            .collect();
        assert_eq!(navigation.len(), 1);
        assert_eq!(navigation[0].y, scene.blocks[0].y);
        assert!(scene.blocks.last().unwrap().y > navigation[0].y);
    }

    #[test]
    fn composing_row_keeps_its_height_with_empty_long_and_paged_results() {
        use crate::candidate_data::{CandidateControl, NEXT_PAGE};
        let mut system = TextSystem::new().unwrap();
        let mut data = CandidateData {
            spelling: "asdf".into(),
            visible: true,
            ..Default::default()
        };
        for size in [19.0, 34.0] {
            data.items.clear();
            data.controls.clear();
            data.total_pages = 0;
            let empty = Scene::build(&mut system, &data, size, 360.0).unwrap();
            assert_eq!(empty.width, 200.0);
            for i in 0..5 {
                data.items.push(CandidateItem {
                    expression_kind: None,
                    disabled: false,
                    label: format!("{}.", i + 1),
                    text: "较长的候选词".repeat(i + 1),
                    hint: "abc".into(),
                });
                data.selection_ids = (0..=i).collect();
                if i == 2 {
                    data.total_pages = 3;
                    data.controls.push(CandidateControl {
                        id: NEXT_PAGE,
                        label: "下一页".into(),
                    });
                }
                let scene = Scene::build(&mut system, &data, size, 360.0).unwrap();
                assert_eq!(scene.height, empty.height);
                assert!(!scene.vertical);
                assert!(scene
                    .blocks
                    .iter()
                    .all(|b| b.x + b.layout.width <= scene.width
                        && b.y + b.layout.height <= scene.height));
                for id in &data.selection_ids {
                    assert!(scene.blocks.iter().any(|b| b.id == Some(*id)));
                }
            }
        }
    }

    #[test]
    fn semantic_styles_and_explicit_layouts_keep_whole_candidate_geometry() {
        use core_engine::skin::parameters;
        use std::sync::Arc;
        let mut system = TextSystem::new().unwrap();
        let mut data = CandidateData {
            visible: true,
            selection_ids: vec![7, 9, 11],
            ..Default::default()
        };
        data.items = (0..3)
            .map(|_| CandidateItem {
                expression_kind: None,
                disabled: false,
                label: "1. ".into(),
                text: "跨平台输入法".repeat(3),
                hint: "abcdef 反查".into(),
            })
            .collect();
        for mode in ["auto", "horizontal", "vertical"] {
            let mut p = parameters::builtin("jade", false).unwrap();
            p.0.insert("layout".into(), mode.into());
            p.0.insert("hint_size".into(), 28.into());
            data.theme = crate::candidate_data::ThemeSnapshot::from_parameters(Arc::new(p));
            for size in [18.0, 28.0, 56.0] {
                let scene = Scene::build(&mut system, &data, size, 400.0).unwrap();
                assert_eq!(
                    scene.blocks.iter().filter_map(|b| b.id).collect::<Vec<_>>(),
                    vec![7, 9, 11]
                );
                assert!(scene
                    .blocks
                    .iter()
                    .all(|b| b.x + b.layout.width <= scene.width));
                assert!(scene
                    .blocks
                    .iter()
                    .all(|b| b.y + b.layout.height <= scene.height));
                if mode == "horizontal" {
                    assert!(!scene.vertical);
                }
                if mode == "vertical" {
                    assert!(scene.vertical);
                }
            }
        }
    }

    #[test]
    fn long_expression_candidates_wrap_without_overlapping_or_losing_selection_ids() {
        let mut system = TextSystem::new().unwrap();
        let mut data = CandidateData {
            visible: true,
            selection_ids: (0..9).collect(),
            ..Default::default()
        };
        data.items = (0..9)
            .map(|i| CandidateItem {
                expression_kind: Some(ExpressionKind::Kaomoji),
                disabled: false,
                label: format!("{}. ", i + 1),
                text: "(๑•̀ㅂ•́)و✧ ".repeat(i + 2),
                hint: "开心 · 关键词匹配".into(),
            })
            .collect();
        for size in [14.0, 28.0, 56.0] {
            let scene = Scene::build(&mut system, &data, size, 350.0).unwrap();
            assert!(scene.vertical);
            assert!(scene.width <= 350.0);
            assert_eq!(
                scene.blocks.iter().filter_map(|b| b.id).collect::<Vec<_>>(),
                data.selection_ids
            );
            for blocks in scene.blocks.windows(2) {
                assert!(blocks[0].y + blocks[0].layout.height <= blocks[1].y);
            }
            assert!(scene
                .blocks
                .iter()
                .all(|b| b.x + b.layout.width <= scene.width));
        }
        data.items.truncate(2);
        for item in &mut data.items {
            item.text = "😀".into();
            item.hint.clear();
            item.expression_kind = Some(ExpressionKind::Emoji);
        }
        assert!(
            !Scene::build(&mut system, &data, 20.0, 800.0)
                .unwrap()
                .vertical
        );
    }
}
