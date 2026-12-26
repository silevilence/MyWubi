//! Cached DirectWrite/Direct2D raster with an optional click-through shadow.
use crate::{
    candidate_data::CandidateData,
    candidate_layout::{foreground, Scene},
    screen_geometry::compute_window_rect,
};
use std::sync::Arc;
use text_render::{Bitmap, Draw, TextSystem};
use windows::{
    core::Result,
    Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*},
};

pub(crate) const SCROLL_UP: usize = usize::MAX - 10;
pub(crate) const SCROLL_DOWN: usize = usize::MAX - 11;

#[derive(Default)]
pub(crate) struct HitMap {
    pub body: text_render::BitmapBody,
    pub items: Vec<(RECT, u64, usize)>,
}

#[derive(Default)]
pub(crate) struct Renderer {
    original: Option<Arc<CandidateData>>,
    appearance: Option<Arc<crate::skin_runtime::Snapshot>>,
    themed: Option<Arc<CandidateData>>,
    system: Option<TextSystem>,
    scene: Option<Scene>,
    browser: Option<text_render::expression_browser::BrowserScene>,
    last: Option<Arc<CandidateData>>,
    geometry: Option<(i32, i32, i32, i32, i32)>,
    position: Option<(i32, i32)>,
    // Owned by the candidate HWND, so Win32 destroys it with the owner.
    shadow: Option<HWND>,
    scroll: f32,
    grid_scroll: f32,
    dirty: bool,
}

impl Renderer {
    pub fn accessible_items(
        &self,
        hits: &[(RECT, u64, usize)],
    ) -> Vec<crate::candidate_accessibility::Item> {
        let Some(data) = &self.last else {
            return Vec::new();
        };
        hits.iter()
            .filter_map(|(rect, token, id)| {
                let (name, selected) = if let Some(browser) = &self.browser {
                    let cell = browser.elements.iter().find(|e| e.id == Some(*id))?;
                    (cell.name.clone(), cell.selected)
                } else if let Some(index) = data.selection_ids.iter().position(|n| n == id) {
                    let item = data.items.get(index)?;
                    (
                        format!("{}，{}", item.text, item.hint),
                        data.highlighted_id() == Some(*id),
                    )
                } else {
                    (
                        data.controls.iter().find(|c| c.id == *id)?.label.clone(),
                        data.highlighted_id() == Some(*id),
                    )
                };
                Some(crate::candidate_accessibility::Item {
                    rect: *rect,
                    token: *token,
                    id: *id,
                    name,
                    selected,
                })
            })
            .collect()
    }
    pub fn scroll(&mut self, delta: f32) {
        self.scroll = (self.scroll + delta).max(0.0);
        self.dirty = true;
    }
    pub fn reset(&mut self, hwnd: HWND) {
        if self.last.is_some() {
            self.hide_shadow(hwnd);
        }
        self.last = None;
        self.scene = None;
        self.browser = None;
        self.scroll = 0.0;
    }

    /// Publish hit geometry only after presenting a new bitmap. A cache hit
    /// leaves both the displayed window and its previous hit map unchanged.
    pub fn draw(&mut self, hwnd: HWND, data: Arc<CandidateData>) -> Result<Option<HitMap>> {
        let appearance = crate::skin_runtime::current();
        let appearance_changed = match (&appearance, &self.appearance) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if appearance_changed
            || self
                .original
                .as_ref()
                .is_none_or(|last| !Arc::ptr_eq(last, &data))
        {
            self.original = Some(data.clone());
            self.appearance = appearance;
            self.themed = Some(if let Some(skin) = &self.appearance {
                let mut themed = (*data).clone();
                if !skin.legacy {
                    themed.theme = crate::candidate_data::ThemeSnapshot::from_parameters(
                        skin.parameters.clone(),
                    );
                    themed.theme.images = skin.images.clone();
                } else {
                    themed.theme.font_size = skin.parameters.number("font_size") as u16;
                    themed.theme.primary_color = skin.parameters.color("code");
                    themed.theme.background_color = skin.parameters.color("background");
                    themed.theme.highlight_color = skin.parameters.color("selected_background");
                }
                Arc::new(themed)
            } else {
                data.clone()
            });
        }
        let data = self.themed.as_ref().cloned().unwrap_or(data);
        let anchor = data
            .anchor
            .or_else(crate::screen_geometry::get_cursor_position);
        let monitor = crate::candidate_window::get_monitor_rect(hwnd, anchor);
        let size = crate::screen_geometry::pt_to_px_for_window(hwnd, data.theme.font_size).max(12);
        let geometry = (monitor.0, monitor.1, monitor.2, monitor.3, size);
        let scale = size as f32 / 19.0;
        let dip = size as f32 / (f32::from(data.theme.font_size) * 96.0 / 72.0).max(1.0);
        let parameters = data.theme.parameters.as_deref();
        let shadow = parameters.map_or(0.0, |p| p.number("shadow") * dip);
        let margin = (shadow * 2.0).ceil() as i32;
        let preferred_width = data
            .theme
            .parameters
            .as_ref()
            .map_or(900.0 * scale, |p| p.number("max_width") * dip);
        let max_width =
            preferred_width.min((monitor.2 - monitor.0 - 16 - margin * 2).max(80) as f32);
        let max_height =
            (650.0 * scale).min((monitor.3 - monitor.1 - 16 - margin * 2).max(80) as f32);
        if self.system.is_none() {
            self.system = Some(TextSystem::new()?);
        }
        let Some(system) = self.system.as_mut() else {
            return Ok(None);
        };
        if let Some(browser) = &data.browser {
            let changed = self
                .last
                .as_ref()
                .is_none_or(|last| !Arc::ptr_eq(last, &data))
                || self.geometry != Some(geometry);
            if changed || self.browser.is_none() {
                let same_group = self.last.as_ref().is_some_and(|last| {
                    last.browser
                        .as_ref()
                        .is_some_and(|b| b.offset == browser.offset)
                        && last.expression.as_ref().map(|q| q.kind)
                            == data.expression.as_ref().map(|q| q.kind)
                }) && self.geometry == Some(geometry);
                let scene = text_render::expression_browser::BrowserScene::build(
                    system,
                    &data,
                    size as f32,
                    (monitor.2 - monitor.0 - 16).max(80) as f32,
                    max_height,
                )?;
                if !same_group {
                    self.scroll = 0.0;
                    self.grid_scroll = 0.0;
                } else if let Some(previous) = self.last.as_ref().and_then(|d| d.browser.as_ref()) {
                    if browser.choosing_category && !previous.choosing_category {
                        self.grid_scroll = self.scroll;
                        self.scroll = 0.0;
                    } else if !browser.choosing_category && previous.choosing_category {
                        self.scroll = self.grid_scroll;
                    }
                }
                if self
                    .last
                    .as_ref()
                    .is_none_or(|last| last.highlighted != data.highlighted)
                {
                    if let Some(id) = data.selection_ids.get(data.highlighted) {
                        self.scroll = scene.reveal(*id, self.scroll);
                    }
                }
                self.browser = Some(scene);
                self.last = Some(data.clone());
                self.geometry = Some(geometry);
                self.dirty = true;
            }
            let Some(scene) = &self.browser else {
                return Ok(None);
            };
            self.scroll = self.scroll.clamp(0.0, scene.scroll_limit);
            let position = anchor
                .map(|a| {
                    compute_window_rect(
                        a,
                        (scene.width.ceil() as i32, scene.height.ceil() as i32),
                        monitor,
                    )
                })
                .unwrap_or((monitor.0 + 8, monitor.1 + 8));
            if !self.dirty && self.position == Some(position) {
                return Ok(None);
            }
            let bitmap = scene.render(system, self.scroll)?;
            let items = scene
                .hits(self.scroll)
                .into_iter()
                .filter_map(|(r, id, _, _)| {
                    data.selection_token.map(|token| {
                        (
                            RECT {
                                left: r.left.ceil() as i32,
                                top: r.top.ceil() as i32,
                                right: r.right.floor() as i32,
                                bottom: r.bottom.floor() as i32,
                            },
                            token,
                            id,
                        )
                    })
                })
                .collect();
            return self.present(hwnd, position, &bitmap, None, items).map(Some);
        }
        self.browser = None;
        let changed = self
            .last
            .as_ref()
            .is_none_or(|last| !Arc::ptr_eq(last, &data))
            || self.geometry != Some(geometry);
        if changed {
            self.scene = Some(Scene::build(system, &data, size as f32, max_width)?);
            self.scroll = 0.0;
            self.dirty = true;
            self.last = Some(data.clone());
            self.geometry = Some(geometry);
        }
        let Some(scene) = &self.scene else {
            return Ok(None);
        };
        let overflow = scene.height > max_height;
        let footer_height = if overflow {
            size as f32 * 1.8 + 8.0
        } else {
            0.0
        };
        let height = scene.height.min(max_height);
        let visible_height = height - footer_height;
        if changed && overflow && (data.keyboard_selection || data.rank_menu.is_some()) {
            if let Some(block) = data
                .highlighted_id()
                .and_then(|id| scene.blocks.iter().find(|b| b.id == Some(id)))
            {
                self.scroll = (block.y + block.layout.height - visible_height)
                    .min(block.y)
                    .max(0.0);
            }
        }
        self.scroll = self
            .scroll
            .clamp(0.0, (scene.height - visible_height).max(0.0));
        let (width, height_px) = (
            scene.width.ceil() as i32 + margin * 2,
            height.ceil() as i32 + margin * 2,
        );
        let position = anchor
            .map(|anchor| compute_window_rect(anchor, (width, height_px), monitor))
            .unwrap_or((monitor.0 + 8, monitor.1 + 8));
        if !self.dirty && self.position == Some(position) {
            return Ok(None);
        }
        let mut draws = Vec::new();
        let mut image_selections = Vec::new();
        let mut next_hits = Vec::new();
        for block in &scene.blocks {
            let top = block.y - self.scroll;
            let bottom = top + block.layout.height;
            if bottom <= 0.0 || top >= visible_height {
                continue;
            }
            if let Some(image) = data
                .theme
                .images
                .get("selected")
                .filter(|_| block.background.is_some())
            {
                let inset = image.image.style.content.map(|v| v as f32 * dip);
                image_selections.push([
                    block.x - inset[0],
                    top - inset[1],
                    block.x + block.layout.width + inset[2],
                    bottom + inset[3],
                ]);
            } else if let Some(color) = block.background {
                draws.push(Draw::RoundFill {
                    left: block.x - 2.0,
                    top,
                    right: block.x + block.layout.width + 2.0,
                    bottom,
                    color,
                    radius: parameters.map_or(0.0, |p| p.number("selected_radius") * dip),
                });
            }
            draws.push(Draw::Text {
                layout: &block.layout,
                x: block.x,
                y: top,
                color: block.color,
            });
            if let (Some(id), Some(token)) = (block.id, data.selection_token) {
                next_hits.push((
                    RECT {
                        left: (block.x - 2.0).floor() as i32,
                        top: top.max(0.0).ceil() as i32,
                        right: (block.x + block.layout.width + 2.0).ceil().min(scene.width) as i32,
                        bottom: bottom.min(visible_height).floor() as i32,
                    },
                    token,
                    id,
                ));
            }
        }
        let scroll_up;
        let scroll_down;
        if overflow {
            // Opaque footer covers scrolled text. Its controls never send host actions.
            draws.push(Draw::Fill {
                left: 0.0,
                top: visible_height,
                right: scene.width,
                bottom: height,
                color: data.theme.background_color,
            });
            scroll_up = system.layout(
                "[ 向上 ]",
                "Segoe UI",
                size as f32,
                scene.width / 2.0 - 12.0,
            )?;
            scroll_down = system.layout(
                "[ 向下 ]",
                "Segoe UI",
                size as f32,
                scene.width / 2.0 - 12.0,
            )?;
            for (layout, x, id) in [
                (&scroll_up, 6.0, SCROLL_UP),
                (&scroll_down, scene.width / 2.0, SCROLL_DOWN),
            ] {
                draws.push(Draw::Text {
                    layout,
                    x,
                    y: visible_height + 4.0,
                    color: foreground(data.theme.background_color),
                });
                next_hits.push((
                    RECT {
                        left: x as i32,
                        top: visible_height.ceil() as i32,
                        right: (x + layout.width).ceil() as i32,
                        bottom: height.ceil() as i32,
                    },
                    data.selection_token.unwrap_or_default(),
                    id,
                ));
            }
        }
        let border = 0xffa0a0a0;
        if parameters.is_none() {
            for (left, top, right, bottom) in [
                (0.0, 0.0, scene.width, 1.0),
                (0.0, height - 1.0, scene.width, height),
                (0.0, 0.0, 1.0, height),
                (scene.width - 1.0, 0.0, scene.width, height),
            ] {
                draws.push(Draw::Fill {
                    left,
                    top,
                    right,
                    bottom,
                    color: border,
                });
            }
        }
        let (bitmap, shadow) = if let Some(p) = parameters {
            for (rect, _, _) in &mut next_hits {
                rect.left += margin;
                rect.right += margin;
                rect.top += margin;
                rect.bottom += margin;
            }
            system
                .render_alpha(scene.width.ceil() as u32, height.ceil() as u32, 0, &draws)?
                .skin_background(
                    &data.theme.images,
                    dip,
                    data.theme.background_color,
                    &image_selections,
                )?
                .window_layers(
                    p.number("corner_radius") * dip,
                    p.number("border_width") * dip,
                    p.color("border"),
                    shadow,
                )?
        } else {
            (
                system.render(
                    width as u32,
                    height_px as u32,
                    data.theme.background_color,
                    &draws,
                )?,
                None,
            )
        };
        self.present(hwnd, position, &bitmap, shadow.as_ref(), next_hits)
            .map(Some)
    }

    fn owned_shadow(&mut self, owner: HWND) -> Option<HWND> {
        // The decoration can be closed independently. Never operate on a
        // recycled HWND belonging to a different owner.
        self.shadow = self
            .shadow
            .filter(|&window| unsafe { GetWindow(window, GW_OWNER) }.ok() == Some(owner));
        self.shadow
    }

    fn hide_shadow(&mut self, owner: HWND) {
        if let Some(shadow) = self.owned_shadow(owner) {
            unsafe {
                let _ = ShowWindow(shadow, SW_HIDE);
            }
        }
    }

    fn show_shadow(&mut self, owner: HWND, position: (i32, i32), bitmap: &Bitmap) -> Result<()> {
        // HTTRANSPARENT alone cannot pass nonzero-alpha pixels to other
        // threads. Only the decorative layer may ignore all mouse input.
        let window = if let Some(window) = self.owned_shadow(owner) {
            window
        } else {
            let window = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                    windows::core::w!("STATIC"),
                    None,
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    Some(owner),
                    None,
                    None,
                    None,
                )?
            };
            self.shadow = Some(window);
            window
        };
        Self::update_layer(window, position, bitmap)?;
        unsafe {
            let _ = ShowWindow(window, SW_SHOWNA);
        }
        Ok(())
    }

    fn present(
        &mut self,
        hwnd: HWND,
        position: (i32, i32),
        bitmap: &Bitmap,
        shadow: Option<&Bitmap>,
        items: Vec<(RECT, u64, usize)>,
    ) -> Result<HitMap> {
        Self::update_layer(hwnd, position, bitmap)?;
        if let Some(decoration) = shadow {
            if let Err(error) = self.show_shadow(hwnd, position, decoration) {
                self.hide_shadow(hwnd);
                log::warn!("候选窗口阴影未显示: {error}");
            }
        } else {
            self.hide_shadow(hwnd);
        }
        self.position = Some(position);
        self.dirty = false;
        Ok(HitMap {
            body: bitmap.body,
            items,
        })
    }

    fn update_layer(hwnd: HWND, position: (i32, i32), bitmap: &Bitmap) -> Result<()> {
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT {
                    x: position.0,
                    y: position.1,
                }),
                Some(&SIZE {
                    cx: bitmap.width as i32,
                    cy: bitmap.height as i32,
                }),
                Some(bitmap.dc()),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF::default(),
                Some(&BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                }),
                ULW_ALPHA,
            )
        }
    }
}
