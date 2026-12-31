//! Working out what the overview shows this frame: the plan the render elements are made from.

use smithay::reexports::wayland_server::Resource;

use super::elements::bar_alpha;
use super::*;

impl JffState {
    /// What to draw for the overview this frame, if there is one. Call before borrowing the
    /// backend, the layout is recomputed every frame, there are few windows.
    pub fn overview_plan(&mut self) -> Option<OverviewPlan> {
        crate::zone!("overview_plan");
        self.overview_tick();
        self.switcher_retarget(false);
        // The wall only exists while a thumbnail is dragged.
        let wall_cells = if self.overview_dragging() {
            self.wall_cells()
        } else {
            Vec::new()
        };
        if let Some(ov) = self.overview.as_mut() {
            while ov.wall_ids.len() < wall_cells.len() {
                ov.wall_ids.push(Id::new());
            }
        }
        let wall_labels = if wall_cells.is_empty() {
            Vec::new()
        } else {
            self.wall_labels(&wall_cells)
        };
        let wall_thumbs = self.wall_thumbs(&wall_cells);
        let (wall_strips, wall_tab_thumbs) = self.wall_tabs(&wall_cells);
        let wallpaper: Vec<(WlSurface, Point<i32, Logical>)> = match self.overview.as_ref() {
            Some(ov) if !wall_cells.is_empty() => {
                let map = layer_map_for_output(&ov.output);
                map.layers_on(Layer::Background)
                    .filter_map(|layer| {
                        let geo = map.layer_geometry(layer)?;
                        Some((layer.wl_surface().clone(), geo.loc))
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        let pan = self.overview.as_ref().map_or(0, Overview::pan_offset);
        let stage = self.stage_wall(pan);
        self.refresh_badges();
        let carry = self.overview.as_mut().and_then(|ov| {
            let dragging = ov.drag.as_ref().map(|drag| drag.window.clone());
            ov.carry.step(dragging)
        });
        // The containers' cells. A container being carried moves as a whole, by as much as the
        // pointer moved the cell it holds it by.
        let groups = self.overview_groups();
        // Every cell runs between the container as it is on the desk and its place in the grid,
        // like its windows do (`lerp_thumb` is linear and the windows sit in the cell by an
        // affine map, so they stay put inside it the whole way). Without this the cell would
        // sit at its final place from the first frame and only fade in, with the windows
        // flying in from outside it.
        let open = self.overview.as_ref()?.progress();
        let cells: Vec<(usize, Thumb)> = self
            .overview_cells(&groups)
            .into_iter()
            .map(|(g, grid)| {
                let group = &groups[g];
                let real = container_view::real_cell(group.area, !group.label.is_empty());
                (g, overview::lerp_thumb(real, grid, open))
            })
            .collect();
        let pointer_at = self
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        // With a wall the dragged thumbnail is as big as one of its squares, so it can be
        // matched with one. On another monitor it is the window's real size, as it will land.
        let overview_rect = output_rect(&self.overview.as_ref()?.output);
        // (how much the dragged window is scaled, the monitor the pointer is on)
        let drag_wall = wall_cells.first().map(|cell| {
            let rects = self.output_rects();
            let here = layout::nearest((pointer_at.x, pointer_at.y), &rects)
                .map(|i| rects[i])
                .unwrap_or(overview_rect);
            let on_overview = here == overview_rect;
            let scale = if on_overview {
                f64::from(cell.2) / f64::from(overview_rect.2.max(1))
            } else {
                1.0
            };
            // Over the overview the carried thumbnail is never shorter than a wall square.
            let min_height = if on_overview { cell.3 } else { 0 };
            (scale, here, min_height)
        });
        // Over a container it steps aside, so the place it would take stays in view.
        let drop = self.overview_drop_target(pointer_at);
        let aside = |thumb: Thumb| match drop {
            Some(_) => Thumb {
                pos: (
                    pointer_at.x.round() as i32 + DROP_CARRY_AWAY,
                    pointer_at.y.round() as i32 + DROP_CARRY_AWAY,
                ),
                size: (
                    ((f64::from(thumb.size.0) * DROP_CARRY_SCALE).round() as i32).max(1),
                    ((f64::from(thumb.size.1) * DROP_CARRY_SCALE).round() as i32).max(1),
                ),
                scale: thumb.scale * DROP_CARRY_SCALE,
            },
            None => thumb,
        };
        // A container being carried moves as a whole, held by the point of its cell the pointer
        // grabbed, and with a wall it is shrunk like a window is: its cell and every window in
        // it by the same factor, so the container is as big as a square of the wall.
        // (the container, its cell in the grid, the cell as carried, the factor)
        let group_drag = self.overview.as_ref().and_then(|ov| {
            let drag = ov.drag.as_ref()?;
            let id = drag.container?;
            let (_, cell) = cells.iter().find(|(g, _)| groups[*g].id == id)?;
            let factor = match drag_wall {
                Some((scale, _, min_height)) => {
                    let mut factor = scale / cell.scale.max(f64::EPSILON);
                    let height = f64::from(cell.size.1.max(1)) * factor;
                    if height < f64::from(min_height) {
                        factor = f64::from(min_height) / f64::from(cell.size.1.max(1));
                    }
                    factor
                }
                None => 1.0,
            };
            let carried = Thumb {
                size: (
                    ((f64::from(cell.size.0) * factor).round() as i32).max(1),
                    ((f64::from(cell.size.1) * factor).round() as i32).max(1),
                ),
                scale: cell.scale * factor,
                ..*cell
            };
            let carried = aside(overview::dragged_thumb(
                carried,
                drag.anchor,
                (pointer_at.x, pointer_at.y),
            ));
            let factor = carried.scale / cell.scale.max(f64::EPSILON);
            Some((id, *cell, carried, factor))
        });
        let mut cell_plans = self.cell_plans(
            &groups,
            &cells,
            group_drag.map(|(id, _, carried, _)| (id, carried)),
        );
        for cell in &mut cell_plans {
            cell.rect.0 += pan;
            if let Some((_, at)) = cell.label.as_mut() {
                at.x += pan;
            }
        }
        let mut style = *self.config.overview();
        let glass = self.overview.as_ref()?.glass();
        if glass {
            style.container_background_color[3] = 0.0;
            style.container_border_width = 0;
            style.selection_color = Some(self.config.border())
                .filter(|border| border.on())
                .map_or(GLASS_SELECTED, |border| border.focus_color);
        }
        let cell_radius = style.container_radius.unwrap_or(self.config.radius() / 2);
        // Rounded cells draw their fill through the corner mask, from a pixel of its colour.
        let cell_fill_pixel = if cell_radius > 0 && style.container_background_color[3] > 0.0 {
            let [r, g, b, _] = style.container_background_color;
            let rgb = [r, g, b];
            let ov = self.overview.as_mut()?;
            if ov.cell_fill_pixel.as_ref().map(|(color, _)| *color) != Some(rgb) {
                let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                ov.cell_fill_pixel = Some((
                    rgb,
                    MemoryRenderBuffer::from_slice(
                        &[byte(r), byte(g), byte(b), 255],
                        Fourcc::Abgr8888,
                        (1, 1),
                        1,
                        Transform::Normal,
                        None,
                    ),
                ));
            }
            ov.cell_fill_pixel
                .as_ref()
                .map(|(_, buffer)| buffer.clone())
        } else {
            None
        };
        let ov = self.overview.as_ref()?;
        let t = ov.progress();
        let at = pointer_at;
        // In the switcher a container is selected as a whole: its cell gets the outline.
        let selected_cell = if ov.switcher.is_some() {
            ov.selected
                .as_ref()
                .and_then(|window| {
                    groups
                        .iter()
                        .position(|group| group.leaves.iter().any(|(leaf, _)| leaf == window))
                })
                .and_then(|g| cells.iter().position(|(index, _)| *index == g))
                .and_then(|n| cell_plans.get(n))
                .map(|cell| cell.rect)
        } else {
            None
        };

        let bare = self.overview_bare();
        let placed = self.overview_placed();
        let clips: Vec<(Rect, f32)> = placed.iter().map(|at| (at.clip, at.depth)).collect();
        let thumbs: Vec<(Window, Thumb)> = placed
            .into_iter()
            .map(|slot| {
                let (window, grid) = (slot.window, slot.thumb);
                // The animation runs between where the window really is and its grid slot.
                let real = self
                    .desk
                    .find_by(|w| *w == window)
                    .map(|entry| {
                        let size = entry.window.geometry().size;
                        Thumb {
                            pos: entry.pos,
                            size: (size.w, size.h),
                            scale: 1.0,
                        }
                    })
                    .unwrap_or(grid);
                let thumb = overview::lerp_thumb(real, grid, t);
                let thumb = match ov
                    .drag
                    .as_ref()
                    .filter(|drag| drag.window == window && drag.container.is_none())
                {
                    Some(drag) => {
                        let thumb = match drag_wall {
                            Some((scale, monitor, min_height)) => {
                                // The size the window has while it is carried, as when it is
                                // dragged by its title: a maximized one is half the monitor
                                // (it maximizes again when dropped), a snapped or fullscreen
                                // one the size it floats at, any other its own.
                                // Over another monitor nothing keeps a thumbnail from
                                // collapsing (the minimum height below is only for the overview's
                                // own monitor), so a window that fills a monitor is carried at
                                // half the monitor it is over, as a maximized one is. Its floating
                                // size is no use there: it can be tiny or none at all, and the
                                // window fills the monitor again when dropped.
                                let half = ((monitor.2 / 2).max(1), (monitor.3 / 2).max(1));
                                let elsewhere = monitor != overview_rect;
                                let carried = self.desk.find_by(|w| *w == window).map_or(
                                    real.size,
                                    |entry| match entry.mode {
                                        WindowMode::Maximized => half,
                                        WindowMode::Snapped(_) | WindowMode::Fullscreen
                                            if elsewhere =>
                                        {
                                            half
                                        }
                                        WindowMode::Snapped(_) | WindowMode::Fullscreen => {
                                            entry.restore.map_or(real.size, |(_, size)| size)
                                        }
                                        WindowMode::Floating => real.size,
                                    },
                                );
                                // The picture is the window's real buffer shrunk by `zoom`, so the
                                // thumbnail is the real size times it: another shape (a snapped
                                // window's restore size) would leave a strip of background
                                // inside the outline.
                                let wanted = (f64::from(carried.0) * scale).max(1.0);
                                let mut zoom = wanted / f64::from(real.size.0.max(1));
                                let height = f64::from(real.size.1.max(1)) * zoom;
                                if height < f64::from(min_height) {
                                    zoom = f64::from(min_height) / f64::from(real.size.1.max(1));
                                }
                                let size = (
                                    ((f64::from(real.size.0) * zoom).round() as i32).max(1),
                                    ((f64::from(real.size.1) * zoom).round() as i32).max(1),
                                );
                                Thumb {
                                    size,
                                    scale: zoom,
                                    ..thumb
                                }
                            }
                            None => thumb,
                        };
                        aside(overview::dragged_thumb(thumb, drag.anchor, (at.x, at.y)))
                    }
                    None => thumb,
                };
                // The windows of a container being carried keep their places in it, shrunk
                // with the cell.
                let thumb = match group_drag {
                    Some((id, cell, carried, factor))
                        if groups.iter().any(|group| {
                            group.id == id && group.leaves.iter().any(|(leaf, _)| *leaf == window)
                        }) =>
                    {
                        Thumb {
                            pos: (
                                carried.pos.0
                                    + (f64::from(thumb.pos.0 - cell.pos.0) * factor).round() as i32,
                                carried.pos.1
                                    + (f64::from(thumb.pos.1 - cell.pos.1) * factor).round() as i32,
                            ),
                            size: (
                                ((f64::from(thumb.size.0) * factor).round() as i32).max(1),
                                ((f64::from(thumb.size.1) * factor).round() as i32).max(1),
                            ),
                            scale: thumb.scale * factor,
                        }
                    }
                    _ => thumb,
                };
                (window, thumb)
            })
            .collect();
        // Thumbnails draw front to back in list order. While closing, the just-focused window
        // was raised in the desk, so follow the desk's real stacking: the window being selected
        // must travel in front, not behind the one that was active.
        // (window, thumbnail, the part that shows, how deep in its stack)
        let mut shown: Vec<(Window, Thumb, Option<Rect>, f32)> = thumbs
            .into_iter()
            .zip(clips)
            .map(|((window, thumb), (clip, depth))| {
                if depth == 0.0 {
                    return (window, thumb, None, 0.0);
                }
                let real = self.desk.find_by(|w| *w == window).map_or(clip, |entry| {
                    let size = entry.window.geometry().size;
                    (entry.pos.0, entry.pos.1, size.w, size.h)
                });
                let clip = overview::lerp_rect(real, clip, t);
                (window, thumb, Some(clip), depth * t as f32)
            })
            .collect();
        // The rest of a stack being carried follows its front window.
        if let Some(drag) = ov.drag.as_ref().filter(|drag| !drag.stack.is_empty()) {
            let front = shown.iter().find(|(window, ..)| *window == drag.window);
            if let Some(front) = front.map(|(_, thumb, ..)| thumb.rect()) {
                for (n, window) in drag.stack.iter().enumerate() {
                    let Some(at) = shown.iter_mut().find(|(w, ..)| w == window) else {
                        continue;
                    };
                    let rect = overview::stack_rect(front, n + 1, stacks::STEP / 2);
                    let size = window.geometry().size;
                    at.1 = overview::cover((size.w, size.h), rect);
                    at.2 = Some(rect);
                    at.3 = (n + 1) as f32;
                }
            }
        }
        for (_, thumb, clip, _) in &mut shown {
            thumb.pos.0 += pan;
            if let Some(clip) = clip {
                clip.0 += pan;
            }
        }
        if ov.closing.is_some() {
            let stacking: Vec<Window> = self
                .desk
                .top_down()
                .map(|entry| entry.window.clone())
                .collect();
            shown.sort_by_key(|(window, ..)| {
                stacking
                    .iter()
                    .position(|w| w == window)
                    .unwrap_or(usize::MAX)
            });
        }
        let mut thumbs = Vec::with_capacity(shown.len());
        let (mut clips, mut depths) = (Vec::new(), Vec::new());
        for (window, thumb, clip, depth) in shown {
            thumbs.push((window, thumb));
            clips.push(clip);
            depths.push(depth);
        }
        let badge_carry = carry.and_then(|(window, mix)| {
            let index = thumbs.iter().position(|(w, _)| *w == window)?;
            Some((index, mix))
        });
        let carry_badge = badge_carry
            .and_then(|(index, _)| thumbs.get(index))
            .and_then(|(window, _)| self.overview_pictures.badge(&badge_key(window)))
            .map(|badge| badge.carried.clone());
        let dragged = ov
            .drag
            .as_ref()
            .and_then(|drag| thumbs.iter().position(|(w, _)| *w == drag.window));
        let dragged_with: Vec<usize> = match group_drag {
            Some((id, ..)) => thumbs
                .iter()
                .enumerate()
                .filter(|(i, (window, _))| {
                    Some(*i) != dragged
                        && groups.iter().any(|group| {
                            group.id == id && group.leaves.iter().any(|(leaf, _)| leaf == window)
                        })
                })
                .map(|(i, _)| i)
                .collect(),
            None => {
                let stack = ov.drag.iter().flat_map(|drag| &drag.stack);
                stack
                    .filter_map(|window| thumbs.iter().position(|(w, _)| w == window))
                    .collect()
            }
        };
        let selected = ov
            .selected
            .as_ref()
            .filter(|_| ov.search.app_selected.is_none())
            .and_then(|s| thumbs.iter().position(|(w, _)| w == s));

        let close = selected
            .filter(|i| (!glass || bare.contains(&thumbs[*i].0)) && ov.shows_close_button())
            .and_then(|index| {
                let rect = overview::close_rect(thumbs.get(index)?.1.rect())?;
                let hot = layout::contains(rect, (at.x, at.y));
                Some((index, self.overview_pictures.close_button(rect.2, hot)))
            });
        let urgent = thumbs
            .iter()
            .enumerate()
            .filter(|(_, (window, _))| {
                (!glass || bare.contains(window)) && window_is_urgent(window)
            })
            .filter_map(|(index, (_, thumb))| {
                let rect = overview::urgent_rect(thumb.rect())?;
                Some((index, self.overview_pictures.urgent_badge(rect.2)))
            })
            .collect();
        // Under a caption only the carried thumbnail has its icon on it.
        let carried_badge = badge_carry.map(|(index, _)| index);
        let badges = thumbs
            .iter()
            .enumerate()
            .map(|(i, (window, _))| {
                (carried_badge == Some(i) || !bare.contains(window))
                    .then(|| self.overview_pictures.badge(&badge_key(window)))
                    .flatten()
                    .map(|badge| badge.picture.clone())
            })
            .collect();
        let output = ov.output.clone();
        let highlight = ov.highlight.clone();
        let ripple =
            Some(ov.opened.elapsed()).filter(|_| ov.switcher.is_none() && ov.closing.is_none());
        let radius = self.config.radius();
        let wall = (!wall_cells.is_empty()).then(|| WallPlan {
            ids: ov.wall_ids.clone(),
            labels: wall_labels,
            thumbs: wall_thumbs,
            strips: wall_strips,
            tab_thumbs: wall_tab_thumbs,
            wallpaper,
            current: self.desk.current_on(&output.name()),
            hover: overview::wall_hit(&wall_cells, (at.x, at.y)),
            radius: radius / 2,
            behind: false,
            dim: None,
            blur: false,
            blur_ids: Vec::new(),
            cells: wall_cells,
        });
        let hidden_tabs: Vec<usize> = thumbs
            .iter()
            .enumerate()
            .filter(|(_, (window, _))| {
                // Typing finds a tab like any other window.
                !ov.search.active()
                    && self
                        .desk
                        .find_by(|w| w == window)
                        .is_some_and(|entry| self.desk.inactive_tab(entry))
            })
            .map(|(i, _)| i)
            .collect();
        // The windows the desk leaves out behind the focused container, as `scene.rs` does.
        let mut hidden_containers = Vec::new();
        let behind_container: Vec<usize> = {
            let mut backdrop = crate::feature::containers::Backdrop::of_focused(
                &self.config,
                &self.desk,
                self.focused_window.as_ref(),
            );
            let mut hidden = Vec::new();
            if let Some(backdrop) = backdrop.as_mut() {
                for entry in self.desk.top_down() {
                    if self.desk.inactive_tab(entry) {
                        continue;
                    }
                    let drawn = crate::feature::containers::drawn_pos(&self.desk, entry);
                    let size = entry.window.geometry().size;
                    if backdrop.hides(entry, drawn, (size.w, size.h)) {
                        hidden.push(entry.window.clone());
                        hidden_containers.extend(entry.container);
                    }
                }
            }
            thumbs
                .iter()
                .enumerate()
                .filter(|(_, (window, _))| hidden.contains(window))
                .map(|(i, _)| i)
                .collect()
        };
        // The strip of a tabbed container goes where it is in the container, in its cell.
        let carried_id = group_drag.map(|(id, ..)| id);
        let mut tab_strips = Vec::new();
        // On their way to the desk the strips can meet, the one in front has to win.
        let stacking: Vec<_> = self
            .desk
            .top_down()
            .filter_map(|entry| entry.container)
            .collect();
        let mut stacked: Vec<_> = cells.iter().collect();
        stacked.sort_by_key(|(g, _)| stacking.iter().position(|id| *id == groups[*g].id));
        for (g, slot) in stacked {
            let group = &groups[*g];
            let Some((buffer, at, pixels)) = self
                .desk
                .container(group.id)
                .filter(|container| container.tabs().is_some())
                .and_then(|container| self.tab_strips.painted(container.id()))
            else {
                continue;
            };
            let cell = match group_drag {
                Some((id, _, carried, _)) if id == group.id => carried,
                _ => *slot,
            };
            let placed =
                container_view::leaf_thumbs(cell, group.area, &[at], !group.label.is_empty());
            if let Some(thumb) = placed.first() {
                let (x, y) = thumb.pos;
                // The picture is drawn at its own size and rescaled by this much (see
                // `tab_strip_elements`).
                let zoom = f64::from(thumb.size.0) / f64::from(pixels.0.max(1));
                let mut thumbs = Vec::new();
                // On a side each tab also shows its window: the same places as on the desk,
                // moved and shrunk by the strip's own ratio.
                if let Some(container) = self.desk.container(group.id) {
                    if let (Some(tabs), Some(area)) = (container.tabs(), container.area()) {
                        thumbs = side_tab_thumbs(
                            &self.desk.tab_windows(group.id),
                            tabs,
                            area,
                            at,
                            (x + pan, y, thumb.size.0),
                            self.config.tabs().radius,
                        );
                    }
                }
                let hidden = hidden_containers.contains(&group.id);
                let alpha = if hidden {
                    (t as f32).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let (mut cards, mut picture_alpha) = (Vec::new(), alpha);
                if glass {
                    // Gone early: it does not end up where the cards do.
                    picture_alpha *= (1.0 - 3.0 * t as f32).clamp(0.0, 1.0);
                    let free = drop.as_ref().and_then(|drop| drop.free_slot(group.id));
                    let color = style.selection_color;
                    (thumbs, cards) = self.tab_cards(group, free, *slot, cell, thumbs, pan, color);
                }
                tab_strips.push(TabStripPlan {
                    picture: buffer.clone(),
                    carried: Some(group.id) == carried_id,
                    at: (x + pan, y, thumb.size.0, thumb.size.1),
                    zoom,
                    thumbs,
                    alpha,
                    picture_alpha,
                    cards,
                });
            }
        }
        let mut plan = OverviewPlan {
            output,
            urgent,
            thumbs,
            clips,
            depths,
            captions: Vec::new(),
            caption_alpha: 0.0,
            drop: None,
            stack_cards: self.overview_pictures.stack_cards(),
            hidden_tabs,
            behind_container,
            tab_strips,
            selected,
            dragged,
            dragged_with,
            cells: cell_plans,
            selected_cell,
            cell_alpha: t as f32,
            cell_fill: style.container_background_color,
            cell_fill_pixel,
            cell_border: (style.container_border_width, style.container_border_color),
            wall_border: (style.border_width, style.border_color),
            backdrop: style
                .backdrop_color
                .map(|color| (color, ov.backdrop_id.clone())),
            cell_radius,
            radius,
            blur_windows: self.config.blur_windows().clone(),
            blur_layers: self.config.blur_layers().clone(),
            search: self.search_plan(),
            ripple,
            close,
            badges,
            badge_alpha: t as f32,
            badge_carry,
            carry_badge,
            title: None,
            wall,
            stage,
            outline: (style.selection_width, style.selection_color),
            glass,
            bars: Vec::new(),
            highlight,
        };
        if glass {
            plan.bars = self.title_bars(&plan, &bare);
            self.card_bars(&mut plan);
        } else if !self.overview.as_ref()?.captioned() {
            plan.title = self.selected_title(&plan);
        }
        plan.captions = self.captions(pan);
        let carried = match group_drag {
            Some((_, _, carried, _)) => Some(overview::shifted(carried, pan).rect()),
            None => plan.dragged.map(|i| plan.thumbs[i].1.rect()),
        };
        if let (Some(target), Some(carried)) = (&drop, carried) {
            plan.drop = Some(self.drop_plan(target, carried, pan));
        }
        plan.caption_alpha = bar_alpha(&plan) * self.caption_alpha();
        Some(plan)
    }

    /// The tabs of `group` beside its floating window in `cell`, on their way there from
    /// `desk`, their pictures in the strip on the desk (none in a strip without pictures).
    /// `free` is a place kept empty between them. `carried` is the cell where a drag has it, smaller, or `cell` again.
    #[allow(clippy::too_many_arguments)]
    fn tab_cards(
        &self,
        group: &Group,
        free: Option<usize>,
        cell: Thumb,
        carried: Thumb,
        desk: Vec<TabThumb>,
        pan: i32,
        color: [f32; 4],
    ) -> (Vec<TabThumb>, Vec<TabCard>) {
        let count = group.tabs.map_or(0, |(count, ..)| count) + usize::from(free.is_some());
        let column = group.tab_column_for(cell, count);
        let (Some(ov), Some((_, mut rects))) = (self.overview.as_ref(), column) else {
            return (Vec::new(), Vec::new());
        };
        // Room for the tab that would be dropped there.
        if let Some(free) = free.filter(|free| *free < rects.len()) {
            rects.remove(free);
        }
        let t = ov.progress();
        let factor = carried.scale / cell.scale.max(f64::EPSILON);
        let small = |length: i32| (f64::from(length) * factor).round() as i32;
        let corner = small((self.config.radius() * 2 / 3).max(4));
        let pointer = self.seat.get_pointer().map(|p| p.current_location());
        let mut thumbs = Vec::new();
        let mut cards = Vec::new();
        let part = |a: i32, b: i32| overview::lerp(a.into(), b.into(), t).round() as i32;
        let between = |a: Rect, b: Rect| {
            (
                part(a.0, b.0),
                part(a.1, b.1),
                part(a.2, b.2),
                part(a.3, b.3),
            )
        };
        let tab_windows = self.desk.tab_windows(group.id);
        let members = self.desk.tab_members(group.id);
        for ((windows, member), rect) in tab_windows.iter().zip(members).zip(rects) {
            let sizes: Vec<Rect> = windows
                .iter()
                .map(|entry| {
                    let size = entry.window.geometry().size;
                    (entry.pos.0, entry.pos.1, size.w, size.h)
                })
                .collect();
            // A tab that tiles windows shows them all, where they are in it.
            let Some(whole) = container_view::bounds(&sizes).filter(|b| b.2 > 0 && b.3 > 0) else {
                continue;
            };
            let bar_size = (rect.2, card_bar(rect.3));
            let bar = small(bar_size.1);
            let rect = (
                carried.pos.0 + small(rect.0 - cell.pos.0) + pan,
                carried.pos.1 + small(rect.1 - cell.pos.1),
                small(rect.2).max(1),
                small(rect.3).max(1),
            );
            let scale = f64::from(rect.2) / f64::from(whole.2);
            let shrunk = |length: i32| (f64::from(length) * scale).round() as i32;
            let mut seen = Vec::new();
            for (entry, size) in windows.iter().zip(&sizes) {
                if size.2 <= 0 || size.3 <= 0 {
                    continue;
                }
                let end = Thumb {
                    pos: (
                        rect.0 + shrunk(size.0 - whole.0),
                        rect.1 + bar + shrunk(size.1 - whole.1),
                    ),
                    size: (shrunk(size.2).max(1), shrunk(size.3).max(1)),
                    scale,
                };
                let from = desk.iter().find(|tab| tab.window == entry.window);
                let (thumb, clip, radius) = match from {
                    Some(from) => {
                        let (clip, radius) = from.clip.unwrap_or((from.thumb.rect(), 0));
                        seen.push((clip, radius));
                        (
                            overview::lerp_thumb(from.thumb, end, t),
                            between(clip, rect),
                            part(radius, corner),
                        )
                    }
                    None => (end, rect, corner),
                };
                thumbs.push(TabThumb {
                    window: entry.window.clone(),
                    thumb,
                    clip: Some((clip, radius)),
                });
            }
            let clips: Vec<Rect> = seen.iter().map(|(clip, _)| *clip).collect();
            let (rect, radius) = match (container_view::bounds(&clips), seen.first()) {
                (Some(from), Some((_, radius))) => {
                    // The bar goes above the picture, where the title is on the desk.
                    let from = (from.0, from.1 - bar, from.2, from.3 + bar);
                    (between(from, rect), part(*radius, corner))
                }
                _ => (rect, corner),
            };
            let hot = pointer.is_some_and(|at| layout::contains(rect, (at.x, at.y)));
            let shown = windows.iter().any(|entry| entry.window == group.focused);
            let [r, g, b, a] = color;
            cards.push(TabCard {
                rect,
                radius,
                window: member.window.clone(),
                title: match windows.len() {
                    0 | 1 => window_title(&member.window),
                    count => format!("{} ({count})", window_title(&member.window)),
                },
                urgent: windows.iter().any(|entry| window_is_urgent(&entry.window)),
                bar_size,
                bar: None,
                mark: (hot || shown).then_some([r, g, b, if hot { a } else { a * 0.6 }]),
                badge: self
                    .overview_pictures
                    .badge(&badge_key(&member.window))
                    .map(|badge| badge.picture.clone()),
            });
        }
        (thumbs, cards)
    }

    /// The title of the selected thumbnail, painted below its icon. Only that one shows a title:
    /// not while a thumbnail is dragged, with an app of the list selected, or on a thumbnail too
    /// small to carry an icon. Painted again only when its text or size changes.
    pub(super) fn selected_title(
        &mut self,
        plan: &OverviewPlan,
    ) -> Option<(usize, MemoryRenderBuffer, (i32, i32))> {
        let fonts = self.osd.fonts()?;
        let ov = self.overview.as_mut()?;
        if ov.drag.is_some() || ov.search.app_selected.is_some() {
            return None;
        }
        let index = plan.selected?;
        let (window, thumb) = plan.thumbs.get(index)?;
        let (_, _, side, _) = overview::badge_rect(thumb.rect())?;
        let (app_id, title) = window
            .toplevel()
            .map(|toplevel| toplevel_names(toplevel.wl_surface()))
            .unwrap_or_default();
        let text = if title.is_empty() { app_id } else { title };
        if text.is_empty() {
            return None;
        }
        let px = ((f64::from(side) * 0.22).round() as i32).clamp(11, 16);
        let max_width = (thumb.size.0 - 2 * (TITLE_SIDE_GAP + TITLE_PAD_X)).max(0) as f32;
        let text = fit_text(fonts, &text, px as f32, max_width);
        if text.is_empty() {
            return None;
        }
        if ov.title_labels.len() > MAX_CELL_LABELS {
            ov.title_labels.clear();
        }
        let key = (text, px);
        if !ov.title_labels.contains_key(&key) {
            let picture = paint_title(fonts, &key.0, px as f32);
            ov.title_labels.insert(
                key.clone(),
                (buffer_of(&picture), (picture.width, picture.height)),
            );
        }
        let (buffer, size) = ov.title_labels.get(&key)?;
        Some((index, buffer.clone(), *size))
    }

    /// The title bars of the floating windows, painted again only when what is on them changes.
    /// They are painted as wide as the window ends up, and shrunk or grown with it on the way.
    fn title_bars(&mut self, plan: &OverviewPlan, bare: &[Window]) -> Vec<BarPlan> {
        let slots = self.overview_slots();
        let urgent_color = self.config.tabs().urgent;
        let pointer = self.seat.get_pointer().map(|p| p.current_location());
        let hot = pointer.and_then(|at| self.overview_close_hit(at));
        let fonts = self.osd.fonts();
        let pictures = &mut self.overview_pictures;
        pictures.trim_bars();
        let mut bars = Vec::with_capacity(plan.thumbs.len());
        for (i, (window, thumb)) in plan.thumbs.iter().enumerate() {
            if bare.contains(window) {
                bars.push(BarPlan {
                    picture: None,
                    height: 0,
                    zoom: 1.0,
                });
                continue;
            }
            let width = slots
                .iter()
                .find(|(w, _)| w == window)
                .map_or(thumb.size.0, |(_, slot)| slot.size.0);
            let zoom = f64::from(thumb.size.0) / f64::from(width.max(1));
            let title = window
                .toplevel()
                .map(|toplevel| toplevel_names(toplevel.wl_surface()).1)
                .unwrap_or_default();
            let (icon, name) = match pictures.badge(&badge_key(window)) {
                Some(badge) => (badge.icon.clone(), badge.name.clone()),
                None => (None, String::new()),
            };
            let look = search_ui::BarLook {
                width,
                height: GLASS_BAR,
                radius: plan.radius,
                fill: (plan.selected == Some(i)).then_some(plan.outline.1),
                urgent: window_is_urgent(window).then_some(urgent_color),
                hot: hot.as_ref() == Some(window),
                card: false,
            };
            // The window is part of it: two bars that look the same are two pictures.
            let key = hash_of((
                window
                    .toplevel()
                    .map(|toplevel| Resource::id(toplevel.wl_surface())),
                &title,
                &name,
                icon.as_ref().map(|icon| &icon.source),
                look.key(),
                fonts.is_some(),
            ));
            let picture = pictures.bar(key, || {
                search_ui::paint_bar(fonts, icon.as_deref(), &name, &title, look)
            });
            bars.push(BarPlan {
                picture: Some(picture),
                height: (f64::from(GLASS_BAR) * zoom).round() as i32,
                zoom,
            });
        }
        bars
    }

    /// The title bars of the tab cards.
    fn card_bars(&mut self, plan: &mut OverviewPlan) {
        let urgent_color = self.config.tabs().urgent;
        let fonts = self.osd.fonts();
        let pictures = &mut self.overview_pictures;
        for card in plan
            .tab_strips
            .iter_mut()
            .flat_map(|strip| &mut strip.cards)
        {
            let (width, height) = card.bar_size;
            if height == 0 {
                continue;
            }
            let zoom = f64::from(card.rect.2) / f64::from(width.max(1));
            let (icon, name) = match pictures.badge(&badge_key(&card.window)) {
                Some(badge) => (badge.icon.clone(), badge.name.clone()),
                None => (None, String::new()),
            };
            let look = search_ui::BarLook {
                width,
                height,
                radius: (plan.radius * 2 / 3).max(4),
                fill: None,
                urgent: card.urgent.then_some(urgent_color),
                hot: false,
                card: true,
            };
            let key = hash_of((
                card.window
                    .toplevel()
                    .map(|toplevel| Resource::id(toplevel.wl_surface())),
                &card.title,
                &name,
                icon.as_ref().map(|icon| &icon.source),
                look.key(),
                fonts.is_some(),
            ));
            let picture = pictures.bar(key, || {
                search_ui::paint_bar(fonts, icon.as_deref(), &name, &card.title, look)
            });
            card.bar = Some(BarPlan {
                picture: Some(picture),
                height: (f64::from(height) * zoom).round() as i32,
                zoom,
            });
        }
    }

    /// Paint the app icon badge of every app with a window in the overview that has none yet.
    /// The icon is the one of the installed app the window's app id belongs to, or one named
    /// like the app id, or else a lettered badge.
    pub(super) fn refresh_badges(&mut self) {
        let Some(ov) = self.overview.as_ref() else {
            return;
        };
        let pictures = &mut self.overview_pictures;
        pictures.refresh(self.osd.fonts_slot(), ov.search.version);
        pictures.trim_badges(|key| {
            let mut windows = ov.windows.iter().chain(&ov.elsewhere);
            windows.any(|window| badge_key(window) == *key)
        });
        let fonts = self.osd.fonts();
        for window in ov.windows.iter().chain(&ov.elsewhere) {
            let key = badge_key(window);
            let (app_id, own_icon) = (key.0.as_str(), key.1 != 0);
            if (app_id.is_empty() && !own_icon) || pictures.badge(&key).is_some() {
                continue;
            }
            let entry = apps::entry_for_app_id(&ov.search.entries, app_id)
                .and_then(|i| ov.search.entries.get(i));
            // What the window says itself comes first, the app's desktop file is the guess. A
            // picture smaller than the badge only wins when there is nothing else: blown up
            // it looks worse than the desktop file's icon.
            let own = window
                .toplevel()
                .filter(|_| own_icon)
                .and_then(|toplevel| toplevel_icon::client_icon(toplevel.wl_surface()));
            let (own_sharp, own_blurry) = match own {
                Some((icon, true)) => (Some(icon), None),
                Some((icon, false)) => (None, Some(icon)),
                None => (None, None),
            };
            let icon = own_sharp
                .or_else(|| {
                    entry.and_then(|entry| crate::feature::app_icons::icon_for(&entry.icon))
                })
                .or_else(|| crate::feature::app_icons::icon_for(app_id))
                .or(own_blurry);
            let name = entry.map_or(app_id, |entry| entry.name.as_str());
            pictures.paint_badge(key.clone(), fonts, icon, name);
        }
    }

    /// The search box and the app list, painted again only when what they show changed.
    pub(super) fn search_plan(&mut self) -> Option<SearchPlan> {
        let translucent = self.config.overview().blur && !self.config.blur().off;
        let style = *self.config.overview();
        let colors = search_ui::Colors {
            background: style.search_background_color,
            font: style.search_font_color,
        };
        let open_apps = self.open_apps();
        let ov = self.overview.as_mut().filter(|ov| ov.switcher.is_none())?;
        let alpha = ov.progress() as f32;
        let layout = search_layout(ov);
        ov.search.list_rect = layout.list_rect;
        ov.search.box_rect = Some(layout.box_rect);
        // `None` while the font loads: the shapes are drawn now and the text follows.
        let fonts = self.osd.fonts();
        let has_fonts = fonts.is_some();

        let (x, y, width, _) = layout.box_rect;
        let key = hash_of((
            ov.search.query.as_str(),
            width,
            has_fonts,
            translucent,
            colors.key(),
        ));
        let query = ov.search.query.as_str();
        // Every opening starts with the empty box.
        let kept = if query.is_empty() {
            &mut self.overview_pictures.empty_box
        } else {
            &mut ov.search.box_paint
        };
        if kept.as_ref().map(|(k, _)| *k) != Some(key) {
            crate::zone!("overview: paint search box");
            let picture = search_ui::paint_box(fonts, query, width, translucent, colors);
            *kept = Some((key, buffer_of(&picture)));
        }
        let box_buffer = kept.as_ref().map(|(_, b)| b.clone())?;

        let list = match layout.list_rect {
            Some((lx, ly, lw, _)) => {
                let rows: Vec<Row> = ov
                    .search
                    .apps
                    .iter()
                    .filter_map(|&i| Some((i, ov.search.entries.get(i)?)))
                    .map(|(i, entry)| Row {
                        open: open_apps.contains(&i),
                        name: entry.name.clone(),
                        detail: entry.generic_name.clone(),
                        icon: crate::feature::app_icons::icon_for(&entry.icon),
                    })
                    .collect();
                let selected = ov.search.app_selected;
                let key = hash_of((&rows, selected, lw, has_fonts, colors.key()));
                if ov.search.list_paint.as_ref().map(|(k, _)| *k) != Some(key) {
                    let picture = search_ui::paint_list(fonts, &rows, selected, lw, colors);
                    ov.search.list_paint = Some((key, buffer_of(&picture)));
                }
                ov.search
                    .list_paint
                    .as_ref()
                    .map(|(_, b)| (b.clone(), Point::from((lx - SHADOW, ly - SHADOW))))
            }
            // Not before the apps are read.
            None if ov.search.active()
                && ov.visible.is_empty()
                && !ov.search.entries.is_empty() =>
            {
                fonts.map(|fonts| {
                    let room = (width - 2 * NOTHING_PAD.0) as f32;
                    let text = crate::trf!("Nothing found for “{text}”", text = query);
                    let text = fit_text(fonts, &text, NOTHING_PX, room);
                    let key = hash_of(("nothing", &text));
                    let (picture, wide) = self.overview_pictures.caption(key, || {
                        let theme = theme::colors();
                        let fill = Some((theme.surface, TITLE_FILL_ALPHA));
                        paint_pill(fonts, &text, NOTHING_PX, fill, theme.text, NOTHING_PAD)
                    });
                    let top = y + search_ui::BOX_HEIGHT + 2 * search_ui::GAP;
                    (picture, Point::from((x + (width - wide) / 2, top)))
                })
            }
            None => None,
        };
        Some(SearchPlan {
            box_buffer,
            box_pos: Point::from((x - SHADOW, y - SHADOW)),
            list,
            box_blur: translucent.then(|| (ov.search_blur.clone(), layout.box_rect)),
            alpha,
        })
    }
}

/// How much of a tab card `height` px tall its title bar takes: nothing on one with no room for
/// the picture too.
fn card_bar(height: i32) -> i32 {
    if height >= 2 * CARD_BAR {
        CARD_BAR
    } else {
        0
    }
}

pub(super) fn window_title(window: &Window) -> String {
    let (app_id, title) = window
        .toplevel()
        .map(|toplevel| toplevel_names(toplevel.wl_surface()))
        .unwrap_or_default();
    if title.is_empty() {
        app_id
    } else {
        title
    }
}

/// The windows under the tabs of a strip on a side, as thumbnails in the overview. `strip` is
/// where the strip is on the desk, `shown` where its picture goes in the overview and how wide.
/// `radius` is that of the tabs.
pub(super) fn side_tab_thumbs(
    tab_windows: &[Vec<&crate::desk::Entry<Window>>],
    tabs: crate::primitives::tab_strip::Tabs,
    area: Rect,
    strip: Rect,
    shown: (i32, i32, i32),
    radius: i32,
) -> Vec<TabThumb> {
    use crate::primitives::tab_strip;
    if !tabs.position.vertical() || strip.2 <= 0 {
        return Vec::new();
    }
    let ratio = f64::from(shown.2) / f64::from(strip.2);
    let small = |length: i32| ((f64::from(length) * ratio).round() as i32).max(1);
    let place = |rect: Rect| {
        (
            shown.0 + (f64::from(rect.0 - strip.0) * ratio).round() as i32,
            shown.1 + (f64::from(rect.1 - strip.1) * ratio).round() as i32,
            small(rect.2),
            small(rect.3),
        )
    };
    let rects = tab_strip::tab_rects(area, tabs, tab_windows.len());
    let content = tab_strip::content_rect(area, tabs);
    let mut out = Vec::new();
    for (windows, rect) in tab_windows.iter().zip(rects) {
        let Some(room) = tab_strip::thumb_area(rect, tabs) else {
            continue;
        };
        for (window, thumb, clip) in
            crate::feature::tabs::tab_pictures(windows, room, content, tabs.style)
        {
            let at = place(thumb.rect());
            out.push(TabThumb {
                window,
                thumb: Thumb {
                    pos: (at.0, at.1),
                    size: (at.2, at.3),
                    scale: thumb.scale * ratio,
                },
                clip: (tabs.style == tab_strip::TabStyle::Glass).then(|| {
                    let corner = crate::feature::tabs::card_inner_radius(radius);
                    (place(clip), small(corner))
                }),
            });
        }
    }
    out
}
