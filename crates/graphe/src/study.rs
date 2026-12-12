//! Study tabs, split panes, verse text, commentary, and cross-references.

use crate::app::GrapheApp;
use crate::dropdown::ModuleDropdown;
use crate::paint;
use crate::session::{CommentarySection, Dialog};

use graphe_domain::i18n;
use graphe_domain::markup::{self, VerseSpan};
use graphe_domain::model::PaneNode;
use graphe_domain::morphology::{resolve_morphology, MorphModule, MorphSources};
use graphe_domain::theme::UiPalette;
use graphe_store::catalog::InstalledModule;
use graphe_store::sqlite::{self, CrossReference};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl GrapheApp {
    pub(crate) fn editor(&mut self, ui: &mut egui::Ui, palette: &UiPalette) {
        #[cfg(test)]
        ui.data_mut(|data| {
            data.remove_temp::<Vec<(String, [f32; 4])>>(egui::Id::unique("pane-layout-marks"));
        });
        #[cfg(test)]
        {
            self.reading.rows_painted = 0;
        }
        self.sync_active_chapter();
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(paint::color(palette.ui_bg))
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ui, |ui| {
                // The tab row sits on the toolbar. A gap here shows the paper fill as a white line.
                ui.spacing_mut().item_spacing.y = 0.0;
                self.workspace_tabs(ui, palette);
                let tree = self.session.tree.clone();
                self.draw_node(ui, &tree, palette, "");
                if self.session.chapter_text.is_empty()
                    && self.modules.iter().all(|module| module.kind != "bible")
                {
                    ui.label(i18n::t("noModules"));
                }
            });
    }

    fn draw_node(&mut self, ui: &mut egui::Ui, node: &PaneNode, palette: &UiPalette, path: &str) {
        let width = ui.available_width().max(0.0);
        let height = ui.available_height().max(0.0);
        match node {
            PaneNode::Leaf { pane_id } => {
                let pane_id = pane_id.clone();
                let spacing = ui.spacing().item_spacing;
                self.fit_region(ui, width, height, spacing, |app, ui| {
                    app.draw_pane(ui, &pane_id, palette);
                });
            }
            PaneNode::Split {
                direction,
                ratio,
                children,
            } => {
                let vertical = direction == "v";
                let span = if vertical { height } else { width };
                let min_px = if vertical {
                    SPLIT_MIN_HEIGHT
                } else {
                    SPLIT_MIN_WIDTH
                };
                let shown = clamp_split_ratio(*ratio as f32, span, min_px);
                let spacing = ui.spacing().item_spacing;
                let left_path = child_path(path, 0);
                let right_path = child_path(path, 1);
                // No gutter: the toolbar color runs across the split and the close
                // control stays inside the pane. The hairline is the drag handle.
                let gesture = if vertical {
                    let top_h = (height * shown).max(0.0);
                    let bottom_h = (height - top_h).max(0.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                            let origin = ui.max_rect().min;
                            self.fit_region(ui, width, top_h, spacing, |app, ui| {
                                app.draw_node(ui, &children.0, palette, &left_path);
                            });
                            self.fit_region(ui, width, bottom_h, spacing, |app, ui| {
                                app.draw_node(ui, &children.1, palette, &right_path);
                            });
                            split_handle(ui, origin, width, top_h, false, palette, path)
                        },
                    )
                    .inner
                } else {
                    let left_w = (width * shown).max(0.0);
                    let right_w = (width - left_w).max(0.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, height),
                        egui::Layout::left_to_right(egui::Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                            let origin = ui.max_rect().min;
                            self.fit_region(ui, left_w, height, spacing, |app, ui| {
                                app.draw_node(ui, &children.0, palette, &left_path);
                            });
                            self.fit_region(ui, right_w, height, spacing, |app, ui| {
                                app.draw_node(ui, &children.1, palette, &right_path);
                            });
                            split_handle(ui, origin, height, left_w, true, palette, path)
                        },
                    )
                    .inner
                };
                self.apply_split_gesture(path, shown, gesture, span, min_px);
            }
        }
    }

    fn apply_split_gesture(
        &mut self,
        path: &str,
        shown: f32,
        gesture: SplitGesture,
        span: f32,
        min_px: f32,
    ) {
        if gesture.delta.abs() > 0.0 && span > 1.0 {
            let (min_ratio, max_ratio) = split_ratio_limits(span, min_px);
            let next = (shown + gesture.delta / span).clamp(min_ratio, max_ratio);
            self.session.set_split_ratio(path, next as f64);
        }
        if gesture.stopped {
            self.note_workspaces();
        }
    }

    fn fit_region(
        &mut self,
        ui: &mut egui::Ui,
        width: f32,
        height: f32,
        spacing: egui::Vec2,
        draw: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        ui.allocate_ui_with_layout(
            egui::vec2(width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing = spacing;
                ui.set_min_size(egui::vec2(width, height));
                draw(self, ui);
            },
        );
    }

    fn draw_pane(&mut self, ui: &mut egui::Ui, pane_id: &str, palette: &UiPalette) {
        let Some(pane) = self.session.panes.get(pane_id).cloned() else {
            return;
        };
        let (book, chapter, _) = self.session.reading_location(pane_id);
        ui.push_id(pane_id, |ui| {
            let pane_rect = ui.max_rect();
            let toolbar_rect = egui::Rect::from_min_size(
                pane_rect.min,
                egui::vec2(pane_rect.width(), crate::chrome::TOOLBAR_HEIGHT),
            );
            let body_rect = egui::Rect::from_min_max(
                egui::pos2(pane_rect.left(), toolbar_rect.bottom()),
                pane_rect.max,
            );
            // Paint the chapter first, clipped to the area under the bar, then
            // paint the bar. Scrolled text stays underneath the controls.
            {
                let mut body = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("pane-body")
                        .max_rect(body_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                body.set_min_size(body_rect.size());
                body.shrink_clip_rect(body_rect);
                #[cfg(test)]
                crate::chrome::mark_layout(&body, &format!("body:{pane_id}"), body.max_rect());
                if pane.pane_type == graphe_domain::model::PaneType::Commentary {
                    self.draw_commentary(&mut body, pane_id, book, chapter, palette);
                } else {
                    self.draw_bible(&mut body, pane_id, book, chapter, palette);
                }
            }
            {
                let mut bar = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("pane-bar")
                        .max_rect(toolbar_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                self.pane_toolbar(&mut bar, pane_id, palette);
            }
        });
    }

    fn draw_bible(
        &mut self,
        ui: &mut egui::Ui,
        pane_id: &str,
        book: i64,
        chapter: i64,
        palette: &UiPalette,
    ) {
        let active_bible = self.session.bible_target(&self.session.active_pane_id) == pane_id;
        let show_strongs = self.session.show_strongs;
        let font = self.session.font_size;
        let dark = self.session.dark;
        let module_path = self
            .session
            .panes
            .get(pane_id)
            .and_then(|pane| pane.module_id.clone())
            .and_then(|id| self.bible_path(Some(&id)).map(Path::to_path_buf))
            .or_else(|| self.bible_path(None).map(Path::to_path_buf));
        let paint = self.prepared_chapter(
            pane_id,
            active_bible,
            book,
            chapter,
            show_strongs,
            module_path.as_deref(),
        );
        let xref_ids = self.session.xref_modules.clone();
        let refs = self
            .reading
            .cross_refs(&self.modules, &xref_ids, book, chapter);
        let selected: HashSet<i64> = if active_bible {
            self.session.selected_verses.iter().copied().collect()
        } else {
            HashSet::new()
        };
        let scroll_verse = active_bible.then_some(self.session.scroll_verse).flatten();
        let scroll_center = self.session.scroll_center;
        let xref_key = xref_ids.join(",");
        // Keep the vertical bar off the side-by-side divider. The grab strip owns that edge.
        let scroll_width = (ui.available_width() - SPLIT_HIT).max(32.0);
        ui.set_max_width(scroll_width);
        let chapter_scroll = paint::scroll_id(ui, ("chapter", pane_id));
        paint::scroll_by_wheel(ui, chapter_scroll, 1.45);
        let mut scroll_target_reached = false;
        let mut rows_grew = false;
        let chapter_view = paint::with_scroll_override(
            egui::ScrollArea::vertical()
                .id_salt(("chapter", pane_id))
                .auto_shrink([false, false])
                .animated(false)
                .scroll_source(egui::containers::scroll_area::ScrollSource {
                    scroll_bar: true,
                    // A press on a verse must not drag the chapter. Dragging is what
                    // made a Bible jump when the other Bible's verse was selected.
                    drag: egui::containers::scroll_area::DragScroll::Never,
                    mouse_wheel: false,
                })
                .max_height(ui.available_height()),
            ui,
            chapter_scroll,
        )
        .show_viewport(ui, |ui, viewport| {
            let full = ui.available_width();
            let row_width = (full - BIBLE_PAD_LEFT - BIBLE_PAD_RIGHT).max(48.0);
            let text_width = (row_width - VERSE_NUM_W).max(32.0);
            let width_px = text_width.round() as i32;
            let content_key = content_layout_key(paint.fingerprint, &xref_key);
            // Measuring every verse on every pixel stalls a drag once several
            // chapters are open. Reuse the last heights while the pointer is down
            // or the width just changed, then measure once it stays put.
            let pointer_down = ui.input(|input| input.pointer.primary_down());
            let held = self.reading.prepare_heights(
                pane_id,
                content_key,
                width_px,
                paint.spans.len(),
                font,
                pointer_down,
            );
            let (heights, provisional) = if let Some(held) = held {
                (held.heights, held.provisional)
            } else {
                #[cfg(test)]
                {
                    self.reading.chapter_measures += 1;
                }
                let heights: Vec<f32> = paint
                    .spans
                    .iter()
                    .enumerate()
                    .map(|(index, spans)| {
                        let verse = paint.verses[index].0;
                        let ref_count = refs.get(&verse).map(Vec::len).unwrap_or(0);
                        self.measure_verse_height(ui, spans, text_width, font, palette, ref_count)
                    })
                    .collect();
                self.reading
                    .set_heights(pane_id, content_key, width_px, font, heights.clone());
                (heights, false)
            };
            if paint.verses.is_empty() {
                if active_bible {
                    self.session.scroll_verse = None;
                }
                let spans = self.chapter_spans(pane_id);
                let message = if self.modules.iter().all(|module| module.kind != "bible") {
                    i18n::t("noModules")
                } else if spans.iter().any(|span| span.book_number == book) {
                    i18n::t("chapterUnavailable")
                } else {
                    i18n::t("bookUnavailable")
                };
                self.draw_bible_empty(ui, pane_id, palette, &message);
                return;
            }
            let total = BIBLE_PAD_TOP + rows_prefix(&heights, heights.len()) + BIBLE_PAD_BOTTOM;
            ui.set_width(full);
            ui.set_min_height(total);
            if let Some(verse) = scroll_verse {
                if let Some(index) = paint.verses.iter().position(|(item, _)| *item == verse) {
                    let is_first = index == 0;
                    let is_last = index + 1 >= paint.verses.len();
                    let align = if !scroll_center {
                        None
                    } else if is_first {
                        Some(egui::Align::TOP)
                    } else if is_last {
                        Some(egui::Align::BOTTOM)
                    } else {
                        Some(egui::Align::Center)
                    };
                    let top = if is_first {
                        ui.max_rect().top()
                    } else {
                        ui.max_rect().top() + BIBLE_PAD_TOP + rows_prefix(&heights, index)
                    };
                    let height = if is_last {
                        heights.get(index).copied().unwrap_or(24.0) + BIBLE_PAD_BOTTOM
                    } else {
                        heights.get(index).copied().unwrap_or(24.0)
                    };
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(ui.max_rect().left() + BIBLE_PAD_LEFT, top),
                        egui::vec2(row_width, height),
                    );
                    ui.scroll_to_rect(rect, align);
                    ui.ctx().request_repaint();

                    let verse_top = BIBLE_PAD_TOP + rows_prefix(&heights, index);
                    let verse_bottom = verse_top + heights.get(index).copied().unwrap_or(24.0);
                    let in_view = verse_bottom > viewport.min.y && verse_top < viewport.max.y;
                    let aligned = if scroll_center && !is_first && !is_last {
                        let max_offset = (total - viewport.height()).max(0.0);
                        let target_offset = (verse_top + height * 0.5 - viewport.height() * 0.5)
                            .clamp(0.0, max_offset);
                        (viewport.min.y - target_offset).abs() <= 4.0
                    } else {
                        in_view
                    };
                    scroll_target_reached = aligned;
                }
            }
            let (start, end) =
                visible_row_span(&heights, BIBLE_PAD_TOP, viewport.min.y, viewport.max.y);
            if start >= end {
                return;
            }
            let y0 = ui.max_rect().top() + BIBLE_PAD_TOP + rows_prefix(&heights, start);
            let mut y1 = ui.max_rect().top() + BIBLE_PAD_TOP + rows_prefix(&heights, end);
            if provisional {
                // The old row heights may be short for the new width. Let the
                // visible rows use their real height down through the viewport.
                y1 = y1.max(ui.max_rect().top() + viewport.max.y);
            }
            let band = egui::Rect::from_min_max(
                egui::pos2(ui.max_rect().left() + BIBLE_PAD_LEFT, y0),
                egui::pos2(
                    ui.max_rect().left() + BIBLE_PAD_LEFT + row_width,
                    y1.max(y0 + 1.0),
                ),
            );
            let mut grew = false;
            ui.scope_builder(egui::UiBuilder::new().max_rect(band), |ui| {
                ui.skip_ahead_auto_ids(start);
                ui.spacing_mut().item_spacing.y = ROW_GAP;
                for index in start..end {
                    let before = ui.cursor().min.y;
                    let verse = paint.verses[index].0;
                    let verse_refs = refs.get(&verse).map(Vec::as_slice).unwrap_or(&[]);
                    self.paint_verse_row(
                        ui,
                        pane_id,
                        verse,
                        &paint.spans[index],
                        text_width,
                        font,
                        dark,
                        selected.contains(&verse),
                        verse_refs,
                        module_path.as_deref(),
                        active_bible,
                        palette,
                    );
                    let stride = (ui.cursor().min.y - before).max(1.0);
                    if self.reading.update_height(pane_id, index, stride, font) {
                        grew = true;
                    }
                    #[cfg(test)]
                    {
                        self.reading.rows_painted += 1;
                    }
                }
            });
            if grew {
                rows_grew = true;
                ui.ctx().request_repaint();
            }
        });
        paint::remember_scroll_extent(
            ui,
            chapter_scroll,
            chapter_view.content_size,
            chapter_view.inner_rect.size(),
        );
        #[cfg(test)]
        {
            let offset = egui::containers::scroll_area::State::load(ui.ctx(), chapter_scroll)
                .map(|state| state.unclamped_offset().y)
                .unwrap_or(0.0);
            crate::chrome::mark_layout(
                ui,
                &format!("chapter-offset:{pane_id}"),
                egui::Rect::from_min_size(
                    egui::pos2(chapter_view.content_size.y, offset),
                    egui::vec2(chapter_view.inner_rect.height(), 1.0),
                ),
            );
        }
        let scroll_attempts_id = egui::Id::unique(("scroll_attempts", pane_id));
        let attempts: usize = ui.data(|d| d.get_temp(scroll_attempts_id)).unwrap_or(0);
        if active_bible && scroll_verse.is_some() {
            let reached_and_settled = (scroll_target_reached && !rows_grew) || attempts >= 5;
            let verse_exists = paint
                .verses
                .iter()
                .any(|(item, _)| Some(*item) == scroll_verse);
            if reached_and_settled || !verse_exists {
                self.session.scroll_verse = None;
                ui.data_mut(|d| d.remove_temp::<usize>(scroll_attempts_id));
            } else {
                ui.data_mut(|d| d.insert_temp(scroll_attempts_id, attempts + 1));
                ui.ctx().request_repaint();
            }
        } else {
            ui.data_mut(|d| d.remove_temp::<usize>(scroll_attempts_id));
        }
    }

    fn select_bible_verse(
        &mut self,
        pane_id: &str,
        verse: i64,
        active_bible: bool,
        shift: bool,
        toggle: bool,
    ) {
        self.session.active_pane_id = pane_id.to_string();
        if active_bible {
            self.session.select_verse(verse, shift, toggle);
            return;
        }
        // The verse is under the pointer, so it is already on screen. Do not
        // request a scroll. Revealing it on the next frame moved a Bible that
        // was sitting on its last verse back toward the top.
        if let Some(pane) = self.session.panes.get_mut(pane_id) {
            pane.selected_verse = Some(verse);
            if !shift && !toggle {
                graphe_domain::panes::push_nav_history_entry(pane);
            }
        }
        self.session.selected_verses = vec![verse];
        self.session.selection_anchor = Some(verse);
        self.session.note_bible_moved(pane_id);
        self.loaded_key.clear();
    }

    fn draw_verse_refs(
        &mut self,
        ui: &mut egui::Ui,
        pane_id: &str,
        refs: &[CrossReference],
        palette: &UiPalette,
    ) {
        if refs.is_empty() {
            return;
        }
        let mut ordered = refs.to_vec();
        order_cross_refs(&mut ordered);
        // The verse number keeps the left column. References start where the verse text starts.
        let width = ui.available_width();
        let wrap = (width - VERSE_NUM_W).max(32.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(VERSE_NUM_W);
            ui.allocate_ui_with_layout(
                egui::vec2(wrap, 0.0),
                egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
                    for reference in &ordered {
                        let opened =
                            graphe_domain::bible_ref::verse_to_open(reference.verse_to_start);
                        let label = format!(
                            "{} {}:{}",
                            i18n::book_name(reference.book_to).short,
                            reference.chapter_to,
                            opened
                        );
                        let text = egui::RichText::new(label)
                            .size(self.session.font_size * 0.55)
                            .color(paint::color(palette.ui_link));
                        let response = ui.add(egui::Label::new(text).sense(egui::Sense::click()));
                        #[cfg(test)]
                        crate::chrome::mark_layout(
                            ui,
                            &format!(
                                "ref:{pane_id}:{}:{}:{}:{}",
                                reference.verse, reference.book_to, reference.chapter_to, opened
                            ),
                            response.rect,
                        );
                        if response.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if response.clicked() {
                            self.follow_ref(
                                pane_id,
                                reference.book_to,
                                reference.chapter_to,
                                Some(opened),
                            );
                            ui.ctx().request_repaint();
                        }
                    }
                },
            );
        });
    }

    fn draw_bible_empty(
        &self,
        ui: &mut egui::Ui,
        pane_id: &str,
        palette: &UiPalette,
        message: &str,
    ) {
        let size = ui.available_size().max(egui::vec2(32.0, 32.0));
        let subtle = paint::color(palette.ui_text_subtle);
        let response = ui.allocate_ui_with_layout(
            size,
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.label(
                    egui::RichText::new(message)
                        .size((self.session.font_size - 2.0).max(12.0))
                        .italics()
                        .color(subtle),
                );
            },
        );
        crate::chrome::mark_layout(
            ui,
            &format!("bible-empty:{pane_id}"),
            response.response.rect,
        );
    }

    fn draw_commentary_empty(&self, ui: &mut egui::Ui, pane_id: &str, palette: &UiPalette) {
        let size = ui.available_size().max(egui::vec2(32.0, 32.0));
        let subtle = paint::color(palette.ui_text_subtle);
        let response = ui.allocate_ui_with_layout(
            size,
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.label(
                    egui::RichText::new(i18n::t("commentaryUnavailable"))
                        .size((self.session.font_size - 2.0).max(12.0))
                        .italics()
                        .color(subtle),
                );
            },
        );
        crate::chrome::mark_layout(
            ui,
            &format!("commentary-empty:{pane_id}"),
            response.response.rect,
        );
    }

    fn draw_commentary(
        &mut self,
        ui: &mut egui::Ui,
        pane_id: &str,
        book: i64,
        chapter: i64,
        palette: &UiPalette,
    ) {
        let module_id = self
            .session
            .panes
            .get(pane_id)
            .and_then(|pane| pane.module_id.clone());
        let module = module_id
            .as_ref()
            .and_then(|id| {
                self.modules
                    .iter()
                    .find(|module| &module.id == id && module.kind == "commentary")
                    .cloned()
            })
            .or_else(|| {
                self.modules
                    .iter()
                    .find(|module| module.kind == "commentary")
                    .cloned()
            });
        let Some(module) = module else {
            self.draw_commentary_empty(ui, pane_id, palette);
            return;
        };
        if self
            .session
            .panes
            .get(pane_id)
            .and_then(|pane| pane.module_id.clone())
            .is_none()
        {
            if let Some(pane) = self.session.panes.get_mut(pane_id) {
                pane.module_id = Some(module.id.clone());
            }
        }
        let paint = self.load_commentary(&module, book, chapter);
        if paint.pieces.is_empty() {
            self.draw_commentary_empty(ui, pane_id, palette);
            return;
        }
        let font = self.session.font_size;
        let text_color = paint::color(palette.ui_text);
        let link_color = paint::color(palette.ui_link);
        let scroll_width = (ui.available_width() - SPLIT_HIT).max(32.0);
        ui.set_max_width(scroll_width);
        let commentary_scroll = paint::scroll_id(ui, ("commentary", pane_id));
        paint::scroll_by_wheel(ui, commentary_scroll, 2.1);
        let _output = paint::with_scroll_override(
            egui::ScrollArea::vertical()
                .id_salt(("commentary", pane_id))
                .auto_shrink([false, false])
                .animated(false)
                .scroll_source(egui::containers::scroll_area::ScrollSource {
                    scroll_bar: true,
                    drag: egui::containers::scroll_area::DragScroll::Never,
                    mouse_wheel: false,
                })
                .max_height(ui.available_height()),
            ui,
            commentary_scroll,
        )
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            let _frame = egui::Frame::new()
                .inner_margin(COMMENTARY_MARGIN)
                .show(ui, |ui| {
                    let inner = ui.available_width().max(32.0);
                    ui.set_min_width(inner);
                    self.paint_commentary_body(
                        ui, pane_id, &paint, inner, font, text_color, link_color,
                    );
                });
            #[cfg(test)]
            crate::chrome::mark_layout(
                ui,
                &format!("commentary-frame:{pane_id}"),
                _frame.response.rect,
            );
        });
        paint::remember_scroll_extent(
            ui,
            commentary_scroll,
            _output.content_size,
            _output.inner_rect.size(),
        );
        #[cfg(test)]
        crate::chrome::mark_layout(
            ui,
            &format!("commentary-view:{pane_id}"),
            _output.inner_rect,
        );
        #[cfg(test)]
        {
            let offset = egui::containers::scroll_area::State::load(ui.ctx(), commentary_scroll)
                .map(|state| state.unclamped_offset().y)
                .unwrap_or(0.0);
            crate::chrome::mark_layout(
                ui,
                &format!("commentary-offset:{pane_id}"),
                egui::Rect::from_min_size(
                    egui::pos2(_output.content_size.y, offset),
                    egui::vec2(_output.inner_rect.height(), 1.0),
                ),
            );
        }
    }

    pub(crate) fn load_all_commentaries(&mut self, book: i64, chapter: i64, verse: Option<i64>) {
        let verse = verse.unwrap_or(1);
        let mut sections = Vec::new();
        for module in self
            .modules
            .iter()
            .filter(|module| module.kind == "commentary")
            .cloned()
        {
            let mut bodies = Vec::new();
            for entry in sqlite::commentary_in_file(&module.path, book, chapter) {
                let end = entry.verse_to.unwrap_or(entry.verse_from);
                if verse < entry.verse_from || verse > end {
                    continue;
                }
                let plain = commentary_plain(&entry.text);
                if !plain.is_empty() {
                    bodies.push(plain);
                }
            }
            if bodies.is_empty() {
                continue;
            }
            sections.push(CommentarySection {
                name: module.name,
                body: bodies.join("\n\n"),
            });
        }
        self.session.commentary_open = vec![false; sections.len()];
        self.session.commentary_sections = sections;
        let name = i18n::book_name(book);
        self.session.commentary_ref = format!("{} {chapter}:{verse}", name.short);
        self.session.dialog = Dialog::AllCommentaries;
    }

    pub(crate) fn follow_ref(
        &mut self,
        pane_id: &str,
        book: i64,
        chapter: i64,
        verse: Option<i64>,
    ) {
        // Verse 0 and a missing verse name the chapter. Open verse 1.
        let verse = graphe_domain::bible_ref::verse_to_open(verse);
        if self
            .session
            .follow_link(pane_id, book, chapter, Some(verse))
        {
            let name = i18n::book_name(book);
            self.session.preview_title = format!("{} {chapter}:{verse}", name.short);
            self.session.preview_book = book;
            self.session.preview_verse = Some(verse);
            self.session.preview_body = self.verse_preview(pane_id, book, chapter, Some(verse));
            self.session.dialog = Dialog::Preview;
            return;
        }
        self.loaded_key.clear();
        self.sync_active_chapter();
    }

    pub(crate) fn module_combo(
        &mut self,
        ui: &mut egui::Ui,
        pane_id: &str,
        kind: &graphe_domain::model::PaneType,
        pane_width: f32,
    ) {
        let wanted = match kind {
            graphe_domain::model::PaneType::Commentary => "commentary",
            graphe_domain::model::PaneType::Bible => "bible",
        };
        let current = self
            .session
            .panes
            .get(pane_id)
            .and_then(|pane| pane.module_id.clone());
        let palette = graphe_domain::theme::palette(self.session.dark);
        let width =
            crate::chrome::toolbar_picker_width(pane_width, ui.ctx().content_rect().width());
        let dropdown =
            ModuleDropdown::from_installed(pane_id, wanted, current.as_deref(), &self.modules)
                .plain()
                .width(width);

        if let Some(id) = dropdown.show(ui, &mut self.store, palette, self.session.dark) {
            if let Some(pane) = self.session.panes.get_mut(pane_id) {
                pane.module_id = Some(id);
            }
            self.loaded_key.clear();
            self.sync_active_chapter();
        }
    }

    /// Raw verse text from the Bible that was clicked. The preview paints it
    /// with the same line as that Bible, Strong's numbers included.
    fn verse_preview(&self, pane_id: &str, book: i64, chapter: i64, verse: Option<i64>) -> String {
        let module_id = self
            .session
            .panes
            .get(pane_id)
            .and_then(|pane| pane.module_id.clone());
        let rows = self
            .bible_path(module_id.as_deref())
            .map(|path| sqlite::chapter_in_file(path, book, chapter))
            .unwrap_or_default();
        if let Some(verse) = verse {
            return rows
                .into_iter()
                .find(|row| row.verse == verse)
                .map(|row| row.text)
                .unwrap_or_default();
        }
        rows.into_iter()
            .map(|row| row.text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn preview_line(&mut self, ui: &egui::Ui, text_width: f32) -> (VerseLayout, f32) {
        let prefix = if self.session.preview_book < 470 {
            "H"
        } else {
            "G"
        };
        let font = self.session.font_size;
        let palette = graphe_domain::theme::palette(self.session.dark);
        let (spans, _) = markup::verse_spans(
            &self.session.preview_body,
            self.session.show_strongs,
            prefix,
        );
        let layout = self.verse_row_layout(ui, &spans, text_width, font, &palette);
        let row_height = layout.galley.rect.height().max(font * 0.8) + 8.0;
        (layout, row_height)
    }

    /// One Bible row for the reference preview: verse number, body, raised Strong's.
    pub(crate) fn paint_preview_verse(&mut self, ui: &mut egui::Ui) {
        let font = self.session.font_size;
        let palette = graphe_domain::theme::palette(self.session.dark);
        let text_width = (ui.available_width() - VERSE_NUM_W).max(32.0);
        let (layout, row_height) = self.preview_line(ui, text_width);
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), row_height),
            egui::Sense::click(),
        );
        #[cfg(test)]
        crate::chrome::mark_layout(ui, "preview-verse", rect);
        if let Some(verse) = self.session.preview_verse {
            paint_verse_number(
                ui,
                rect,
                &layout,
                verse,
                font,
                paint::color(palette.ui_verse_num),
            );
        }
        let origin = verse_galley_origin(rect, text_width, &layout);
        ui.painter().galley(
            origin,
            Arc::clone(&layout.galley),
            paint::color(palette.ui_text),
        );
        let module_path = self.preview_bible_path();
        let pointer = response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos());
        let strong = pointer
            .and_then(|pos| strong_at(&layout, origin, pos))
            .cloned();
        if let Some(code) = strong.as_ref().and_then(|hit| hit.morph.clone()) {
            if let Some(path) = module_path.as_deref() {
                let meaning = self.morph_text(path, &code);
                if !meaning.is_empty() {
                    paint::hover_tip(response.clone(), format!("{code}: {meaning}"));
                }
            }
        }
        if response.clicked() {
            if let Some(hit) = &strong {
                self.lookup_dict_with_context(
                    &hit.display,
                    hit.morph.as_deref(),
                    hit.lemma.as_deref(),
                    module_path.as_deref(),
                );
            }
        }
    }

    /// Height of the preview row before the dialog decides whether it fits.
    /// `row_width` is the row inside the card padding, including the verse number.
    pub(crate) fn preview_verse_height(&mut self, ui: &egui::Ui, row_width: f32) -> f32 {
        let text_width = (row_width - VERSE_NUM_W).max(32.0);
        self.preview_line(ui, text_width).1
    }

    fn preview_bible_path(&self) -> Option<std::path::PathBuf> {
        let pane_id = self
            .session
            .link_target
            .clone()
            .unwrap_or_else(|| self.session.bible_target(&self.session.active_pane_id));
        let module_id = self
            .session
            .panes
            .get(&pane_id)
            .and_then(|pane| pane.module_id.clone());
        self.bible_path(module_id.as_deref())
            .map(|path| path.to_path_buf())
    }

    pub(crate) fn morph_text(&mut self, path: &Path, code: &str) -> String {
        if !self.morphs.contains_key(path) {
            self.morphs
                .insert(path.to_path_buf(), sqlite::load_morphology_in_file(path));
        }
        let loaded = &self.morphs[path];
        let lang = i18n::get_current_lang().as_str();
        let sources = MorphSources {
            bible: Some(MorphModule {
                tables: loaded,
                has_indications: loaded.has_indications,
                has_language_column: loaded.has_language_column,
                info_language: loaded.info_language.as_deref(),
                articles_language: loaded.articles_language.as_deref(),
            }),
            dictionary: None,
        };
        resolve_morphology(&sources, Some(code), Some(lang))
            .map(|result| result.display_text)
            .unwrap_or_default()
    }

    fn prepared_chapter(
        &mut self,
        pane_id: &str,
        active: bool,
        book: i64,
        chapter: i64,
        show_strongs: bool,
        module_path: Option<&Path>,
    ) -> ChapterPaint {
        let prefix = if book < 470 { "H" } else { "G" };
        if active {
            let fingerprint = text_fingerprint(&self.session.chapter_text, show_strongs, prefix);
            let key = format!("a|{pane_id}|{book}|{chapter}");
            if let Some(paint) = self.reading.cached_chapter(&key, Some(fingerprint)) {
                return paint;
            }
            let verses = self.session.chapter_text.clone();
            return self
                .reading
                .insert_chapter(key, fingerprint, verses, show_strongs, prefix);
        }
        let path = module_path
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_default();
        let key = format!("f|{path}|{book}|{chapter}|{show_strongs}");
        if let Some(paint) = self.reading.cached_chapter(&key, None) {
            return paint;
        }
        let verses: Vec<(i64, String)> = module_path
            .map(|path| {
                sqlite::chapter_in_file(path, book, chapter)
                    .into_iter()
                    .map(|verse| (verse.verse, verse.text))
                    .collect()
            })
            .unwrap_or_default();
        // Row heights are stored by this fingerprint. Zero made every inactive
        // chapter share one table, so the Bible that lost the selection took
        // the other translation's row heights and its scroll offset snapped.
        let fingerprint = text_fingerprint(&verses, show_strongs, prefix);
        self.reading
            .insert_chapter(key, fingerprint, verses, show_strongs, prefix)
    }

    pub(crate) fn load_commentary(
        &mut self,
        module: &InstalledModule,
        book: i64,
        chapter: i64,
    ) -> CommentaryPaint {
        let lang = i18n::get_current_lang().as_str();
        let key = commentary_key(&module.path, book, chapter, lang);
        if let Some(paint) = self.reading.commentary.get(&key) {
            return paint.clone();
        }
        let entries = sqlite::commentary_in_file(&module.path, book, chapter);
        let (pieces, anchors) = if entries.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            pieces_from_entries(&entries, self.matcher(), chapter)
        };
        let mut paint = CommentaryPaint::new(pieces);
        paint.anchors = Arc::new(anchors);
        if self.reading.commentary.len() >= 24 {
            self.reading.commentary.clear();
        }
        self.reading.commentary.insert(key, paint.clone());
        paint
    }

    fn verse_row_layout(
        &mut self,
        ui: &egui::Ui,
        spans: &[VerseSpan],
        text_width: f32,
        font: f32,
        palette: &UiPalette,
    ) -> VerseLayout {
        let key = verse_layout_key(spans, text_width, font, palette);
        if let Some(hit) = self.reading.verse_layouts.get(&key) {
            return hit.clone();
        }
        #[cfg(test)]
        {
            self.reading.verse_layouts_built += 1;
        }
        let layout = verse_layout(ui, spans, text_width, font, palette);
        if self.reading.verse_layouts.len() >= 180 && !self.reading.verse_layouts.contains_key(&key)
        {
            self.reading.verse_layouts.clear();
        }
        self.reading.verse_layouts.insert(key, layout.clone());
        layout
    }

    fn measure_verse_height(
        &mut self,
        ui: &egui::Ui,
        spans: &[VerseSpan],
        text_width: f32,
        font: f32,
        palette: &UiPalette,
        ref_count: usize,
    ) -> f32 {
        let layout = self.verse_row_layout(ui, spans, text_width, font, palette);
        row_height_from_galley(layout.galley.rect.height(), font, ref_count, text_width)
    }

    fn paint_verse_row(
        &mut self,
        ui: &mut egui::Ui,
        pane_id: &str,
        verse: i64,
        spans: &[VerseSpan],
        text_width: f32,
        font: f32,
        dark: bool,
        selected: bool,
        refs: &[CrossReference],
        module_path: Option<&Path>,
        active_bible: bool,
        palette: &UiPalette,
    ) {
        let layout = self.verse_row_layout(ui, spans, text_width, font, palette);
        let row_height = layout.galley.rect.height().max(font * 0.8) + 8.0;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), row_height),
            egui::Sense::click(),
        );
        #[cfg(test)]
        crate::chrome::mark_layout(ui, &format!("verse:{pane_id}:{verse}"), rect);
        let fill = if selected {
            verse_selected_fill(dark, palette)
        } else {
            egui::Color32::TRANSPARENT
        };
        if fill != egui::Color32::TRANSPARENT {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(2), fill);
        }
        let bar = if selected {
            paint::color(if dark {
                palette.ui_link
            } else {
                palette.ui_link_strong
            })
        } else if response.hovered() {
            paint::color_alpha(palette.ui_link, 140)
        } else {
            egui::Color32::TRANSPARENT
        };
        ui.painter().rect_filled(
            egui::Rect::from_min_size(rect.left_top(), egui::vec2(3.0, rect.height())),
            0.0,
            bar,
        );
        paint_verse_number(
            ui,
            rect,
            &layout,
            verse,
            font,
            paint::color(palette.ui_verse_num),
        );
        let origin = verse_galley_origin(rect, text_width, &layout);
        ui.painter().galley(
            origin,
            Arc::clone(&layout.galley),
            paint::color(palette.ui_text),
        );
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let pointer = response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos());
        let strong = pointer
            .and_then(|pos| strong_at(&layout, origin, pos))
            .cloned();
        if let Some(code) = strong.as_ref().and_then(|hit| hit.morph.clone()) {
            if let Some(path) = module_path {
                let meaning = self.morph_text(path, &code);
                if !meaning.is_empty() {
                    paint::hover_tip(response.clone(), format!("{code}: {meaning}"));
                }
            }
        }
        if response.clicked() {
            ui.ctx().memory_mut(|mem| mem.stop_text_input());
            if let Some(plugin) = ui
                .ctx()
                .plugin_opt::<egui::text_selection::LabelSelectionState>()
            {
                plugin.lock().clear_selection();
            }
            let (shift, toggle) = click_modifiers(ui);
            self.select_bible_verse(pane_id, verse, active_bible, shift, toggle);
            if !shift && !toggle {
                if let Some(hit) = &strong {
                    self.lookup_dict_with_context(
                        &hit.display,
                        hit.morph.as_deref(),
                        hit.lemma.as_deref(),
                        module_path,
                    );
                }
            }
        }
        let menu_id = egui::Id::unique(("strong-menu", pane_id, verse));
        if response.secondary_clicked() {
            if let Some(hit) = &strong {
                let saved = hit.clone();
                ui.data_mut(|data| data.insert_temp(menu_id, saved));
            } else {
                ui.data_mut(|data| data.remove_temp::<StrongHit>(menu_id));
            }
        }
        let menu_open = ui
            .data(|data| data.get_temp::<StrongHit>(menu_id))
            .is_some();
        if menu_open {
            response.context_menu(|ui| {
                let Some(hit) = ui.data(|data| data.get_temp::<StrongHit>(menu_id)) else {
                    return;
                };
                if ui.button(i18n::t("strongsSearchOccurrences")).clicked() {
                    self.session.query = format!("strong:{}", hit.display);
                    self.session.focus_sidebar("search");
                    self.run_search();
                    ui.close();
                }
                if ui.button(i18n::t("strongsDictionaryLookup")).clicked() {
                    self.lookup_dict_with_context(
                        &hit.display,
                        hit.morph.as_deref(),
                        hit.lemma.as_deref(),
                        module_path,
                    );
                    ui.close();
                }
            });
        }
        self.draw_verse_refs(ui, pane_id, refs, palette);
    }

    fn paint_commentary_body(
        &mut self,
        ui: &mut egui::Ui,
        pane_id: &str,
        paint: &CommentaryPaint,
        width: f32,
        font: f32,
        text_color: egui::Color32,
        link_color: egui::Color32,
    ) {
        let width_px = width.round() as i32;
        // Reflowing a whole commentary on every pixel of a sidebar or split drag
        // stalls the frame. Keep the last wrap until the pointer is up and the
        // width has stayed put for a frame.
        let pointer_down = ui.input(|input| input.pointer.primary_down());
        let cached = self.reading.commentary_galley(
            pane_id,
            paint.fingerprint,
            width_px,
            font,
            text_color,
            link_color,
            pointer_down,
        );
        // A long chapter is wrapped in one galley. A font click used to do that
        // on the UI thread and the window sat still for seconds. The open part
        // is wrapped now; the rest keeps an estimated height until it scrolls in.
        if cached.is_none() && piece_char_total(&paint.pieces) > COMMENTARY_FULL_CHARS {
            self.paint_commentary_window(
                ui, pane_id, paint, width, width_px, font, text_color, link_color,
            );
            return;
        }
        let (galley, links) = if let Some(cached) = cached {
            cached
        } else {
            self.note_commentary_layout(&paint.pieces);
            let (galley, links) =
                commentary_layout(ui, &paint.pieces, width, font, text_color, link_color);
            let links = Arc::new(links);
            self.reading.store_commentary_galley(
                pane_id,
                GalleyKey::new(paint.fingerprint, width_px, font, text_color, link_color),
                Arc::clone(&galley),
                Arc::clone(&links),
            );
            (galley, links)
        };
        let response = ui.add(egui::Label::new(Arc::clone(&galley)).selectable(true));
        let rect = response.rect;
        #[cfg(test)]
        crate::chrome::mark_layout(ui, &format!("commentary-text:{pane_id}"), rect);
        if let Some(verse) = self.session.commentary_scroll_verse(pane_id) {
            if let Some(index) = anchor_for_verse(&paint.anchors, verse) {
                let local = galley.pos_from_cursor(egui::text::CCursor::new(index));
                ui.scroll_to_rect(local.translate(rect.min.to_vec2()), Some(egui::Align::TOP));
                ui.ctx().request_repaint();
                self.session.clear_commentary_scroll(pane_id);
            } else if !paint.pieces.is_empty() {
                self.session.clear_commentary_scroll(pane_id);
            }
        }
        let pointer = response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos())
            .or_else(|| ui.input(|i| i.pointer.interact_pos()))
            .or_else(|| ui.input(|i| i.pointer.latest_pos()));
        let link = pointer.and_then(|pos| link_at(&galley, rect.min, &links, pos));
        if link.is_some() && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            if let Some(hit) = link {
                self.follow_ref(pane_id, hit.book, hit.chapter, hit.verse);
                if let Some(plugin) = ui
                    .ctx()
                    .plugin_opt::<egui::text_selection::LabelSelectionState>()
                {
                    plugin.lock().clear_selection();
                }
                ui.ctx().request_repaint();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_commentary_window(
        &mut self,
        ui: &mut egui::Ui,
        pane_id: &str,
        paint: &CommentaryPaint,
        width: f32,
        width_px: i32,
        font: f32,
        text_color: egui::Color32,
        link_color: egui::Color32,
    ) {
        let total = piece_char_total(&paint.pieces);
        let (mut char_from, mut char_to) = visible_char_window(ui, width, font, total);
        let jumping = self.session.commentary_scroll_verse(pane_id).is_some();
        // Set when the reader scrolls off the pinned note. The slice is rebuilt
        // at that character and scrolled there, so the estimate matches again.
        let mut handoff: Option<usize> = None;
        let pin_id = commentary_pin_id(pane_id);
        let mut kept_pin: Option<CommentaryPin> = None;
        if let Some(verse) = self.session.commentary_scroll_verse(pane_id) {
            if let Some(index) = anchor_for_verse(&paint.anchors, verse) {
                (char_from, char_to) =
                    verse_char_window(index, total, width, font, ui.clip_rect().height());
                // The offset changes at the end of this frame. The next frame
                // records where the note actually sits.
                kept_pin = Some(CommentaryPin {
                    char_from,
                    anchor: index,
                    settled: false,
                    above: 0.0,
                });
            }
        } else if let Some(pin) = ui.data(|data| data.get_temp::<CommentaryPin>(pin_id)) {
            let above = (ui.clip_rect().min.y - ui.cursor().min.y).max(0.0);
            let span = commentary_slice_span(width, font, ui.clip_rect().height());
            if !pin.settled || (above - pin.above).abs() <= 4.0 {
                char_from = pin.char_from.min(total.saturating_sub(1));
                char_to = char_from.saturating_add(span.max(1)).min(total);
                if char_to <= char_from {
                    char_to = (char_from + 1).min(total);
                }
                kept_pin = Some(CommentaryPin {
                    char_from,
                    anchor: pin.anchor,
                    settled: true,
                    above: if pin.settled { pin.above } else { above },
                });
            } else if let Some(window) = self.reading.commentary_window(pane_id) {
                let origin = chars_before(&paint.pieces, window.start);
                let top = scroll_top_after_pin(
                    &window.galley,
                    origin,
                    pin.anchor,
                    above - pin.above,
                    total,
                );
                (char_from, char_to) = slice_at(top, total, span);
                handoff = Some(top);
            }
        }
        if let Some(pin) = kept_pin {
            ui.data_mut(|data| data.insert_temp(pin_id, pin));
        } else {
            ui.data_mut(|data| data.remove_temp::<CommentaryPin>(pin_id));
        }
        let key = GalleyKey::new(paint.fingerprint, width_px, font, text_color, link_color);
        // Keep this slice while its own text is selected. Rebuilding it on a
        // scroll moves the galley by a character and the selection follows the
        // index onto the next letters. A selection in another pane must not
        // freeze the slice, and a verse jump still replaces it.
        let text_selected = ui.data(|data| {
            data.get_temp::<bool>(commentary_selection_id(pane_id))
                .unwrap_or(false)
        });
        let locked_span =
            if !jumping && (text_selected || ui.input(|input| input.pointer.primary_down())) {
                self.reading
                    .commentary_window(pane_id)
                    .filter(|window| window.key == key)
                    .map(|window| (window.start, window.end))
            } else {
                None
            };
        let (start, end) =
            locked_span.unwrap_or_else(|| piece_span(&paint.pieces, char_from, char_to));
        let cached = self
            .reading
            .commentary_window(pane_id)
            .filter(|window| window.key == key && window.start == start && window.end == end)
            .map(|window| (Arc::clone(&window.galley), Arc::clone(&window.links)));
        let (galley, links) = if let Some(cached) = cached {
            cached
        } else {
            let slice = &paint.pieces[start..end];
            self.note_commentary_layout(slice);
            let (galley, links) = commentary_layout(ui, slice, width, font, text_color, link_color);
            let links = Arc::new(links);
            self.reading.store_commentary_window(
                pane_id,
                CommentaryWindow {
                    key,
                    start,
                    end,
                    galley: Arc::clone(&galley),
                    links: Arc::clone(&links),
                },
            );
            (galley, links)
        };
        let before = chars_before(&paint.pieces, start);
        let shown = chars_before(&paint.pieces, end) - before;
        let after = total.saturating_sub(before + shown);
        ui.add_space(estimated_text_height(before, width, font));
        let response = ui.add(egui::Label::new(Arc::clone(&galley)).selectable(true));
        let rect = response.rect;
        #[cfg(test)]
        crate::chrome::mark_layout(ui, &format!("commentary-text:{pane_id}"), rect);
        let scroll_to = if let Some(verse) = self.session.commentary_scroll_verse(pane_id) {
            let index = anchor_for_verse(&paint.anchors, verse);
            self.session.clear_commentary_scroll(pane_id);
            index
        } else {
            handoff
        };
        if let Some(index) = scroll_to {
            let local = index.saturating_sub(before);
            let cursor = galley.pos_from_cursor(egui::text::CCursor::new(local));
            ui.scroll_to_rect(cursor.translate(rect.min.to_vec2()), Some(egui::Align::TOP));
            ui.ctx().request_repaint();
        }
        let pointer = response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos())
            .or_else(|| ui.input(|i| i.pointer.interact_pos()))
            .or_else(|| ui.input(|i| i.pointer.latest_pos()));
        let link = pointer.and_then(|pos| link_at(&galley, rect.min, &links, pos));
        if link.is_some() && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            if let Some(hit) = link {
                self.follow_ref(pane_id, hit.book, hit.chapter, hit.verse);
                if let Some(plugin) = ui
                    .ctx()
                    .plugin_opt::<egui::text_selection::LabelSelectionState>()
                {
                    plugin.lock().clear_selection();
                }
                ui.ctx().request_repaint();
            }
        }
        let on_label = response.hovered()
            || response.dragged()
            || response.drag_stopped()
            || response.clicked();
        let press_elsewhere = ui.input(|input| input.pointer.any_pressed()) && !on_label;
        let has_selection = crate::app::label_has_selection(ui.ctx());
        let next_selected = if jumping || !has_selection || press_elsewhere {
            false
        } else if on_label
            && (response.dragged()
                || response.drag_stopped()
                || ui.input(|input| input.pointer.primary_down()))
        {
            true
        } else {
            text_selected
        };
        ui.data_mut(|data| data.insert_temp(commentary_selection_id(pane_id), next_selected));
        ui.add_space(estimated_text_height(after, width, font));
    }

    fn note_commentary_layout(&mut self, pieces: &[CommentaryPiece]) {
        #[cfg(test)]
        {
            self.reading.commentary_layouts += 1;
            self.reading.commentary_chars += piece_char_total(pieces);
        }
        #[cfg(not(test))]
        {
            let _ = pieces;
        }
    }
}

struct SplitGesture {
    delta: f32,
    stopped: bool,
}

/// Hairline on the shared edge, with a grab strip that does not reserve a gutter.
/// `vertical` is a left/right divider. The returned delta is in pixels along the drag.
fn split_handle(
    ui: &egui::Ui,
    origin: egui::Pos2,
    span: f32,
    at: f32,
    vertical: bool,
    palette: &UiPalette,
    path: &str,
) -> SplitGesture {
    let line = if vertical {
        egui::Rect::from_min_size(
            egui::pos2(origin.x + at - 0.5, origin.y),
            egui::vec2(1.0, span),
        )
    } else {
        egui::Rect::from_min_size(
            egui::pos2(origin.x, origin.y + at - 0.5),
            egui::vec2(span, 1.0),
        )
    };
    let hit = if vertical {
        line.expand2(egui::vec2(SPLIT_HIT * 0.5, 0.0))
    } else {
        line.expand2(egui::vec2(0.0, SPLIT_HIT * 0.5))
    };
    let response = ui.interact(
        hit,
        egui::Id::unique(("split-handle", path)),
        egui::Sense::drag(),
    );
    let cursor = if vertical {
        egui::CursorIcon::ResizeHorizontal
    } else {
        egui::CursorIcon::ResizeVertical
    };
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(cursor);
    }
    let color = if response.hovered() || response.dragged() {
        palette.ui_text_subtle
    } else {
        palette.ui_border
    };
    let mid = if vertical {
        [line.center_top(), line.center_bottom()]
    } else {
        [line.left_center(), line.right_center()]
    };
    ui.painter()
        .line_segment(mid, egui::Stroke::new(1.0_f32, paint::color(color)));
    #[cfg(test)]
    {
        crate::chrome::mark_layout(ui, "split-rule", line);
        let axis = if vertical { "x" } else { "y" };
        crate::chrome::mark_layout(ui, &format!("split-handle:{axis}:{path}"), hit);
    }
    let delta = if response.dragged() {
        if vertical {
            response.drag_delta().x
        } else {
            response.drag_delta().y
        }
    } else {
        0.0
    };
    SplitGesture {
        delta,
        stopped: response.drag_stopped(),
    }
}

fn child_path(path: &str, index: usize) -> String {
    if path.is_empty() {
        index.to_string()
    } else {
        format!("{path}/{index}")
    }
}

/// Each side keeps enough room for a toolbar. The saved ratio stays inside 0.1–0.9.
fn split_ratio_limits(span: f32, min_px: f32) -> (f32, f32) {
    if !span.is_finite() || span <= 1.0 {
        return (0.5, 0.5);
    }
    let min_ratio = (min_px / span).clamp(0.1, 0.5);
    let max_ratio = (1.0 - min_px / span).clamp(0.5, 0.9);
    if min_ratio > max_ratio {
        (0.5, 0.5)
    } else {
        (min_ratio, max_ratio)
    }
}

fn clamp_split_ratio(ratio: f32, span: f32, min_px: f32) -> f32 {
    let ratio = if ratio.is_finite() { ratio } else { 0.5 };
    let (min_ratio, max_ratio) = split_ratio_limits(span, min_px);
    ratio.clamp(min_ratio, max_ratio)
}

fn verse_selected_fill(dark: bool, palette: &UiPalette) -> egui::Color32 {
    if dark {
        paint::color_alpha(palette.ui_link_soft, 96)
    } else {
        paint::color_alpha(palette.ui_link_strong, 64)
    }
}

fn click_modifiers(ui: &egui::Ui) -> (bool, bool) {
    ui.input(|input| {
        (
            input.modifiers.shift,
            input.modifiers.ctrl || input.modifiers.command,
        )
    })
}

/// Grab strip centered on the hairline. It overlaps both panes and does not open a gap.
const SPLIT_HIT: f32 = 6.0;
const SPLIT_MIN_WIDTH: f32 = 168.0;
const SPLIT_MIN_HEIGHT: f32 = 88.0;

/// Space around the bible list so the first and last verse can scroll clear of the pane edge.
const BIBLE_PAD_LEFT: f32 = 8.0;
const BIBLE_PAD_RIGHT: f32 = 24.0;
const BIBLE_PAD_TOP: f32 = 10.0;
const BIBLE_PAD_BOTTOM: f32 = 28.0;
const VERSE_NUM_W: f32 = 36.0;
const ROW_GAP: f32 = 1.0;

/// Commentary text inset. The bottom margin is taller so the last line can scroll fully into view.
const COMMENTARY_MARGIN: egui::Margin = egui::Margin {
    left: 16,
    right: 18,
    top: 12,
    bottom: 28,
};

#[derive(Clone)]
pub(crate) struct ChapterPaint {
    fingerprint: u64,
    verses: Arc<Vec<(i64, String)>>,
    spans: Arc<Vec<Vec<VerseSpan>>>,
}

#[derive(Clone)]
pub(crate) struct CommentaryPaint {
    pub(crate) pieces: Arc<Vec<CommentaryPiece>>,
    fingerprint: u64,
    /// `(verse_from, verse_to, char index)` so a Bible verse can scroll this chapter.
    pub(crate) anchors: Arc<Vec<(i64, i64, usize)>>,
}

impl CommentaryPaint {
    pub(crate) fn new(pieces: impl Into<Arc<Vec<CommentaryPiece>>>) -> Self {
        let pieces = pieces.into();
        let fingerprint = pieces_fingerprint(&pieces);
        Self {
            pieces,
            fingerprint,
            anchors: Arc::new(Vec::new()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct GalleyKey {
    pub(crate) fingerprint: u64,
    pub(crate) width: i32,
    pub(crate) font_bits: u32,
    pub(crate) text: u32,
    pub(crate) link: u32,
}

impl GalleyKey {
    fn new(
        fingerprint: u64,
        width: i32,
        font: f32,
        text: egui::Color32,
        link: egui::Color32,
    ) -> Self {
        Self {
            fingerprint,
            width,
            font_bits: font.to_bits(),
            text: color_key(text),
            link: color_key(link),
        }
    }

    fn same_style(self, other: Self) -> bool {
        self.fingerprint == other.fingerprint
            && self.font_bits == other.font_bits
            && self.text == other.text
            && self.link == other.link
    }
}

fn color_key(color: egui::Color32) -> u32 {
    u32::from_le_bytes(color.to_array())
}

struct CommentaryGalley {
    galley: Arc<egui::Galley>,
    links: Arc<Vec<LinkHit>>,
}

pub(crate) struct CommentaryWindow {
    pub(crate) key: GalleyKey,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) galley: Arc<egui::Galley>,
    pub(crate) links: Arc<Vec<LinkHit>>,
}

struct RowHeights {
    font_bits: u32,
    rows: Vec<f32>,
    measured: Vec<bool>,
}

#[derive(Clone, Copy)]
struct PaneGalleyState {
    key: GalleyKey,
    seen_width: i32,
}

#[derive(Clone, Copy)]
struct PaneHeightState {
    key: u64,
    painted_width: i32,
    seen_width: i32,
}

#[derive(Clone, Debug)]
pub(crate) enum CommentaryPiece {
    Text(String),
    Rich {
        text: String,
        italic: bool,
        bold: bool,
        underline: bool,
    },
    Heading(String),
    Break,
    ParagraphBreak,
    HeadingBreak,
    Link {
        label: String,
        book: i64,
        chapter: i64,
        verse: Option<i64>,
    },
}

struct ChapterSlot {
    fingerprint: u64,
    paint: ChapterPaint,
}

#[derive(Clone, Default)]
struct StrongHit {
    start: usize,
    end: usize,
    display: String,
    morph: Option<String>,
    lemma: Option<String>,
}

#[derive(Clone)]
struct VerseLayout {
    galley: Arc<egui::Galley>,
    strongs: Vec<StrongHit>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LinkHit {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) book: i64,
    pub(crate) chapter: i64,
    pub(crate) verse: Option<i64>,
}

pub(crate) struct ReadingCache {
    chapters: HashMap<String, ChapterSlot>,
    xrefs: HashMap<String, Arc<HashMap<i64, Vec<CrossReference>>>>,
    pub(crate) commentary: HashMap<String, CommentaryPaint>,
    commentary_galleys: HashMap<GalleyKey, CommentaryGalley>,
    commentary_windows: HashMap<String, CommentaryWindow>,
    pane_galleys: HashMap<String, PaneGalleyState>,
    coverage: HashMap<PathBuf, Arc<HashMap<i64, Vec<i64>>>>,
    /// Row heights kept by chapter and width, so switching studies does not measure again.
    heights: HashMap<(u64, i32), RowHeights>,
    pane_heights: HashMap<String, PaneHeightState>,
    verse_text: HashMap<String, Vec<(i64, String)>>,
    /// Shaped verse lines. Scrolling paints these again instead of wrapping the words.
    verse_layouts: HashMap<u64, VerseLayout>,
    #[cfg(test)]
    pub(crate) rows_painted: usize,
    #[cfg(test)]
    pub(crate) verse_layouts_built: u32,
    #[cfg(test)]
    pub(crate) commentary_layouts: u32,
    #[cfg(test)]
    pub(crate) commentary_chars: usize,
    #[cfg(test)]
    pub(crate) chapter_measures: u32,
}

impl ReadingCache {
    pub(crate) fn new() -> Self {
        Self {
            chapters: HashMap::new(),
            xrefs: HashMap::new(),
            commentary: HashMap::new(),
            commentary_galleys: HashMap::new(),
            commentary_windows: HashMap::new(),
            pane_galleys: HashMap::new(),
            coverage: HashMap::new(),
            heights: HashMap::new(),
            pane_heights: HashMap::new(),
            verse_text: HashMap::new(),
            verse_layouts: HashMap::new(),
            #[cfg(test)]
            rows_painted: 0,
            #[cfg(test)]
            verse_layouts_built: 0,
            #[cfg(test)]
            commentary_layouts: 0,
            #[cfg(test)]
            commentary_chars: 0,
            #[cfg(test)]
            chapter_measures: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.chapters.clear();
        self.xrefs.clear();
        self.commentary.clear();
        self.commentary_galleys.clear();
        self.commentary_windows.clear();
        self.pane_galleys.clear();
        self.coverage.clear();
        self.heights.clear();
        self.pane_heights.clear();
        self.verse_text.clear();
        self.verse_layouts.clear();
    }

    /// Drop shaped lines after a font change. Parsed chapters and the row
    /// table stay, so the next frame can scale the old heights and wrap only
    /// the rows on screen.
    pub(crate) fn drop_shaped(&mut self) {
        self.verse_layouts.clear();
        self.commentary_galleys.clear();
        self.commentary_windows.clear();
        self.pane_galleys.clear();
    }

    #[cfg(test)]
    pub(crate) fn has_galleys(&self) -> bool {
        !self.verse_layouts.is_empty()
            || !self.commentary_windows.is_empty()
            || !self.commentary_galleys.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn strong_click_pos(&self, row_rect: egui::Rect, display: &str) -> Option<egui::Pos2> {
        let text_width = (row_rect.width() - VERSE_NUM_W).max(32.0);
        for layout in self.verse_layouts.values() {
            if (layout.galley.rect.height() + 8.0 - row_rect.height()).abs() > 2.0 {
                continue;
            }
            if let Some(hit) = layout.strongs.iter().find(|h| h.display == display) {
                let origin = verse_galley_origin(row_rect, text_width, layout);
                let rect = layout
                    .galley
                    .pos_from_cursor(egui::text::CCursor::new(hit.start));
                return Some(origin + egui::vec2(rect.min.x + 6.0, rect.center().y));
            }
        }
        None
    }

    pub(crate) fn cached_verse_text(&self, key: &str) -> Option<Vec<(i64, String)>> {
        self.verse_text.get(key).cloned()
    }

    pub(crate) fn remember_verse_text(&mut self, key: String, verses: Vec<(i64, String)>) {
        if self.verse_text.len() >= 32 && !self.verse_text.contains_key(&key) {
            self.verse_text.clear();
        }
        self.verse_text.insert(key, verses);
    }

    /// A galley already wrapped for this commentary. Other studies stay in the map,
    /// and a drag reuses the last wrap until the button is up and the width has settled.
    fn commentary_galley(
        &mut self,
        pane_id: &str,
        fingerprint: u64,
        width: i32,
        font: f32,
        text: egui::Color32,
        link: egui::Color32,
        pointer_down: bool,
    ) -> Option<(Arc<egui::Galley>, Arc<Vec<LinkHit>>)> {
        let want = GalleyKey::new(fingerprint, width, font, text, link);
        let state = self.pane_galleys.get(pane_id).copied();
        let width_changed =
            state.is_some_and(|state| state.key.same_style(want) && state.seen_width != width);
        if let Some(hit) = self.commentary_galleys.get(&want) {
            self.pane_galleys.insert(
                pane_id.to_string(),
                PaneGalleyState {
                    key: want,
                    seen_width: width,
                },
            );
            return Some((Arc::clone(&hit.galley), Arc::clone(&hit.links)));
        }
        if pointer_down || width_changed {
            if let Some(state) = state.filter(|state| state.key.same_style(want)) {
                if let Some(hit) = self.commentary_galleys.get(&state.key) {
                    self.pane_galleys.insert(
                        pane_id.to_string(),
                        PaneGalleyState {
                            key: state.key,
                            seen_width: width,
                        },
                    );
                    return Some((Arc::clone(&hit.galley), Arc::clone(&hit.links)));
                }
            }
        }
        None
    }

    fn store_commentary_galley(
        &mut self,
        pane_id: &str,
        key: GalleyKey,
        galley: Arc<egui::Galley>,
        links: Arc<Vec<LinkHit>>,
    ) {
        if self.commentary_galleys.len() >= 12 && !self.commentary_galleys.contains_key(&key) {
            if let Some(old) = self.commentary_galleys.keys().next().copied() {
                self.commentary_galleys.remove(&old);
            }
        }
        self.commentary_galleys
            .insert(key, CommentaryGalley { galley, links });
        self.pane_galleys.insert(
            pane_id.to_string(),
            PaneGalleyState {
                key,
                seen_width: key.width,
            },
        );
    }

    pub(crate) fn commentary_window(&self, pane_id: &str) -> Option<&CommentaryWindow> {
        self.commentary_windows.get(pane_id)
    }

    fn store_commentary_window(&mut self, pane_id: &str, window: CommentaryWindow) {
        self.commentary_windows.insert(pane_id.to_string(), window);
    }

    fn cached_chapter(&self, key: &str, fingerprint: Option<u64>) -> Option<ChapterPaint> {
        let slot = self.chapters.get(key)?;
        if fingerprint.is_some_and(|expected| slot.fingerprint != expected) {
            return None;
        }
        Some(slot.paint.clone())
    }

    fn insert_chapter(
        &mut self,
        key: String,
        fingerprint: u64,
        verses: Vec<(i64, String)>,
        show_strongs: bool,
        prefix: &str,
    ) -> ChapterPaint {
        let spans = Arc::new(
            verses
                .iter()
                .map(|(_, text)| markup::verse_spans(text, show_strongs, prefix).0)
                .collect::<Vec<_>>(),
        );
        let paint = ChapterPaint {
            fingerprint,
            verses: Arc::new(verses),
            spans,
        };
        if self.chapters.len() >= 32 {
            self.chapters.clear();
        }
        self.chapters.insert(
            key,
            ChapterSlot {
                fingerprint,
                paint: paint.clone(),
            },
        );
        paint
    }

    #[cfg(test)]
    pub(crate) fn insert_cross_refs(
        &mut self,
        book: i64,
        chapter: i64,
        module_ids: &str,
        grouped: HashMap<i64, Vec<CrossReference>>,
    ) {
        let key = format!("{book}:{chapter}:{module_ids}");
        self.xrefs.insert(key, Arc::new(grouped));
    }

    pub(crate) fn cross_refs(
        &mut self,
        modules: &[InstalledModule],
        ids: &[String],
        book: i64,
        chapter: i64,
    ) -> Arc<HashMap<i64, Vec<CrossReference>>> {
        let key = format!("{book}:{chapter}:{}", ids.join(","));
        if let Some(hit) = self.xrefs.get(&key) {
            return Arc::clone(hit);
        }
        let mut grouped: HashMap<i64, Vec<CrossReference>> = HashMap::new();
        for id in ids {
            if let Some(module) = modules.iter().find(|module| &module.id == id) {
                for reference in sqlite::cross_refs_in_file(&module.path, book, chapter) {
                    grouped.entry(reference.verse).or_default().push(reference);
                }
            }
        }
        let grouped = Arc::new(grouped);
        if self.xrefs.len() >= 16 {
            self.xrefs.clear();
        }
        self.xrefs.insert(key, Arc::clone(&grouped));
        grouped
    }

    pub(crate) fn coverage_map(&mut self, path: &Path) -> Arc<HashMap<i64, Vec<i64>>> {
        if let Some(hit) = self.coverage.get(path) {
            return Arc::clone(hit);
        }
        let map = Arc::new(
            sqlite::commentary_coverage_in_file(path)
                .into_iter()
                .collect::<HashMap<_, _>>(),
        );
        self.coverage.insert(path.to_path_buf(), Arc::clone(&map));
        map
    }

    fn prepare_heights(
        &mut self,
        pane_id: &str,
        key: u64,
        width: i32,
        len: usize,
        font: f32,
        pointer_down: bool,
    ) -> Option<HeldRows> {
        let font_bits = font.to_bits();
        let state = self.pane_heights.get(pane_id).copied();
        let width_changed =
            state.is_some_and(|state| state.key == key && state.seen_width != width);
        let stored = self.heights.get(&(key, width)).and_then(|row| {
            (row.rows.len() == len).then(|| (row.font_bits, row.rows.clone(), row.measured.clone()))
        });
        if let Some((stored_bits, rows, measured)) = stored {
            // A font step keeps this slot. Scale the old rows and measure only
            // the ones on screen; the rest stay scaled until they scroll in.
            let scaled = stored_bits != font_bits;
            let heights = if scaled {
                scale_rows(&rows, stored_bits, font)
            } else {
                rows
            };
            let provisional = scaled || measured.iter().any(|row| !*row);
            if scaled {
                self.heights.insert(
                    (key, width),
                    RowHeights {
                        font_bits,
                        measured: vec![false; heights.len()],
                        rows: heights.clone(),
                    },
                );
            }
            self.pane_heights.insert(
                pane_id.to_string(),
                PaneHeightState {
                    key,
                    painted_width: width,
                    seen_width: width,
                },
            );
            return Some(HeldRows {
                heights,
                provisional,
            });
        }
        if pointer_down || width_changed {
            let fallback = self
                .heights
                .iter()
                .find(|((stored, _), row)| *stored == key && row.rows.len() == len)
                .map(|((_, painted), row)| {
                    let same_font = row.font_bits == font_bits;
                    let heights = if same_font {
                        row.rows.clone()
                    } else {
                        scale_rows(&row.rows, row.font_bits, font)
                    };
                    (*painted, heights, same_font)
                });
            if let Some((painted_width, heights, same_font)) = fallback {
                // The new width stays unstored so the settle frame still measures.
                // A different font is display-only and must not overwrite the old table.
                self.pane_heights.insert(
                    pane_id.to_string(),
                    PaneHeightState {
                        key,
                        painted_width: if same_font { painted_width } else { width },
                        seen_width: width,
                    },
                );
                return Some(HeldRows {
                    heights,
                    provisional: true,
                });
            }
        }
        None
    }

    fn set_heights(&mut self, pane_id: &str, key: u64, width: i32, font: f32, heights: Vec<f32>) {
        if self.heights.len() >= 24 && !self.heights.contains_key(&(key, width)) {
            if let Some(old) = self.heights.keys().next().copied() {
                self.heights.remove(&old);
            }
        }
        self.heights.insert(
            (key, width),
            RowHeights {
                font_bits: font.to_bits(),
                measured: vec![true; heights.len()],
                rows: heights,
            },
        );
        self.pane_heights.insert(
            pane_id.to_string(),
            PaneHeightState {
                key,
                painted_width: width,
                seen_width: width,
            },
        );
    }

    fn update_height(&mut self, pane_id: &str, index: usize, height: f32, font: f32) -> bool {
        let Some(state) = self.pane_heights.get(pane_id).copied() else {
            return false;
        };
        let Some(slot) = self.heights.get_mut(&(state.key, state.painted_width)) else {
            return false;
        };
        if slot.font_bits != font.to_bits() || index >= slot.rows.len() {
            return false;
        }
        let changed = (slot.rows[index] - height).abs() > 1.0;
        slot.rows[index] = height;
        if index < slot.measured.len() {
            slot.measured[index] = true;
        }
        changed
    }
}

struct HeldRows {
    heights: Vec<f32>,
    provisional: bool,
}

pub(crate) fn commentary_key(path: &Path, book: i64, chapter: i64, lang: &str) -> String {
    format!("{}|{book}|{chapter}|{lang}", path.display())
}

fn text_fingerprint(verses: &[(i64, String)], show_strongs: bool, prefix: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    show_strongs.hash(&mut hasher);
    prefix.hash(&mut hasher);
    verses.len().hash(&mut hasher);
    for (verse, text) in verses {
        verse.hash(&mut hasher);
        text.hash(&mut hasher);
    }
    hasher.finish()
}

/// Canon order, then chapter and verse. The same target is shown once.
fn order_cross_refs(refs: &mut Vec<CrossReference>) {
    refs.sort_by_key(|reference| {
        let canon = graphe_domain::books::graphe_to_tw_book(reference.book_to);
        let canon = if canon < 0 { i64::MAX } else { canon };
        (
            canon,
            reference.chapter_to,
            reference.verse_to_start.unwrap_or(0),
        )
    });
    refs.dedup_by(|a, b| {
        a.book_to == b.book_to
            && a.chapter_to == b.chapter_to
            && a.verse_to_start == b.verse_to_start
    });
}

fn content_layout_key(fingerprint: u64, xref_key: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    fingerprint.hash(&mut hasher);
    xref_key.hash(&mut hasher);
    hasher.finish()
}

fn scale_rows(rows: &[f32], old_bits: u32, new_font: f32) -> Vec<f32> {
    let old_font = f32::from_bits(old_bits);
    let factor = if old_font.abs() < 0.01 {
        1.0
    } else {
        new_font / old_font
    };
    rows.iter().map(|height| height * factor).collect()
}

/// A commentary longer than this is wrapped only for the open slice.
/// Shorter chapters stay one galley, so selection and scrolling to the end
/// stay exact. The wheel regression is about 16k characters.
const COMMENTARY_FULL_CHARS: usize = 24_000;

fn piece_char_len(piece: &CommentaryPiece) -> usize {
    match piece {
        CommentaryPiece::Break => 1,
        CommentaryPiece::ParagraphBreak | CommentaryPiece::HeadingBreak => 2,
        CommentaryPiece::Text(text)
        | CommentaryPiece::Heading(text)
        | CommentaryPiece::Rich { text, .. }
        | CommentaryPiece::Link { label: text, .. } => text.chars().count(),
    }
}

fn piece_char_total(pieces: &[CommentaryPiece]) -> usize {
    pieces.iter().map(piece_char_len).sum()
}

pub(crate) fn chars_before(pieces: &[CommentaryPiece], end: usize) -> usize {
    pieces.iter().take(end).map(piece_char_len).sum()
}

/// Piece range that covers the character window `[from, to)`.
fn piece_span(pieces: &[CommentaryPiece], from: usize, to: usize) -> (usize, usize) {
    if pieces.is_empty() || from >= to {
        return (0, 0);
    }
    let mut start = 0usize;
    let mut cursor = 0usize;
    let mut started = false;
    for (index, piece) in pieces.iter().enumerate() {
        let next = cursor + piece_char_len(piece);
        if !started && next > from {
            start = index;
            started = true;
        }
        cursor = next;
        if started && cursor >= to {
            return (start, index + 1);
        }
    }
    if started {
        (start, pieces.len())
    } else {
        (pieces.len(), pieces.len())
    }
}

fn estimated_text_height(chars: usize, width: f32, font: f32) -> f32 {
    if chars == 0 {
        return 0.0;
    }
    let chars_per_line = (width / (font * 0.48)).max(12.0);
    let line_h = (font * 1.45).max(16.0);
    (chars as f32 / chars_per_line).ceil().max(1.0) * line_h
}

fn visible_char_window(ui: &egui::Ui, width: f32, font: f32, total: usize) -> (usize, usize) {
    if total == 0 {
        return (0, 0);
    }
    let chars_per_line = (width / (font * 0.48)).max(12.0);
    let line_h = (font * 1.45).max(16.0);
    let above = (ui.clip_rect().min.y - ui.cursor().min.y).max(0.0);
    let slop = line_h * 2.0;
    let from_y = (above - slop).max(0.0);
    let to_y = above + ui.clip_rect().height() + slop;
    let char_from = ((from_y / line_h) * chars_per_line).floor() as usize;
    let span = (((to_y - from_y) / line_h) * chars_per_line * 1.4)
        .ceil()
        .max(1.0) as usize;
    let char_from = char_from.min(total.saturating_sub(1));
    let char_to = char_from.saturating_add(span).clamp(char_from + 1, total);
    (char_from, char_to)
}

/// How many characters fill the commentary pane, with a little extra so a
/// small scroll does not run off the laid-out slice.
fn commentary_slice_span(width: f32, font: f32, view_height: f32) -> usize {
    let chars_per_line = (width / (font * 0.48)).max(12.0);
    let line_h = (font * 1.45).max(16.0);
    let lines = (view_height / line_h).ceil().max(8.0);
    ((lines * chars_per_line) * 1.4).ceil().max(chars_per_line) as usize
}

/// Character slice that fills the commentary pane, with the verse near the top.
/// A short slice leaves the rest of the pane blank.
fn verse_char_window(
    index: usize,
    total: usize,
    width: f32,
    font: f32,
    view_height: f32,
) -> (usize, usize) {
    if total == 0 {
        return (0, 0);
    }
    let span = commentary_slice_span(width, font, view_height);
    // Start at the note. A lead of earlier characters is often a stack of short
    // lines, taller than this estimate, and the next frame then skips the opening.
    let mut char_from = index;
    let mut char_to = char_from.saturating_add(span.max(1));
    if char_to > total {
        char_to = total;
        char_from = char_to.saturating_sub(span);
    }
    let char_from = char_from.min(index).min(total.saturating_sub(1));
    let char_to = char_to.clamp(char_from + 1, total);
    (char_from, char_to)
}

/// Slice kept after a verse jump. The scroll offset is the real height of the
/// text above the note. Turning that height back into a character index assumes
/// every line is full, so a run of short lines is read as a later paragraph
/// and the opening scrolls out of sight.
#[derive(Clone, Copy, Debug, Default)]
struct CommentaryPin {
    char_from: usize,
    /// Character the verse jump placed at the top of the view.
    anchor: usize,
    /// False on the jump frame, before the scroll offset has been applied.
    settled: bool,
    /// `clip.top - cursor.y` once the note is sitting still.
    above: f32,
}

fn commentary_pin_id(pane_id: &str) -> egui::Id {
    egui::Id::unique(("commentary-pin", pane_id))
}

fn commentary_selection_id(pane_id: &str) -> egui::Id {
    egui::Id::unique(("commentary-text-selected", pane_id))
}

/// A window that starts at `index`, so that character can sit at the top.
fn slice_at(index: usize, total: usize, span: usize) -> (usize, usize) {
    if total == 0 {
        return (0, 0);
    }
    let char_from = index.min(total.saturating_sub(1));
    let char_to = char_from
        .saturating_add(span.max(1))
        .clamp(char_from + 1, total);
    (char_from, char_to)
}

/// Where the viewport top lands after the reader scrolls off a pinned note.
/// The delta is in real pixels; the galley supplies the line height, so the
/// next slice starts in the same coordinate system as the character estimate.
fn scroll_top_after_pin(
    galley: &egui::Galley,
    origin: usize,
    anchor: usize,
    delta_y: f32,
    total: usize,
) -> usize {
    if total == 0 {
        return 0;
    }
    let galley_chars = galley.job.text.chars().count();
    let local = anchor.saturating_sub(origin).min(galley_chars);
    let anchor_y = galley
        .pos_from_cursor(egui::text::CCursor::new(local))
        .min
        .y;
    let height = galley.rect.height().max(1.0);
    let (span_chars, span_h) = if delta_y >= 0.0 {
        (
            galley_chars.saturating_sub(local).max(1) as f32,
            (height - anchor_y).max(1.0),
        )
    } else {
        (local.max(1) as f32, anchor_y.max(1.0))
    };
    let shift = delta_y / span_h * span_chars;
    let next = if shift >= 0.0 {
        anchor.saturating_add(shift.round() as usize)
    } else {
        anchor.saturating_sub((-shift).round() as usize)
    };
    next.min(total.saturating_sub(1))
}

pub(crate) fn rows_prefix(heights: &[f32], count: usize) -> f32 {
    heights.iter().take(count).sum()
}

/// Rows that intersect the viewport, plus one neighbor on each side.
pub(crate) fn visible_row_span(
    heights: &[f32],
    pad_top: f32,
    view_min: f32,
    view_max: f32,
) -> (usize, usize) {
    if heights.is_empty() {
        return (0, 0);
    }
    let mut y = pad_top;
    let mut first = None;
    let mut last = 0usize;
    for (index, height) in heights.iter().enumerate() {
        let bottom = y + *height;
        if bottom > view_min && y < view_max {
            if first.is_none() {
                first = Some(index);
            }
            last = index;
        }
        y = bottom;
    }
    let Some(first) = first else {
        if view_max <= pad_top {
            return (0, 1.min(heights.len()));
        }
        return (heights.len() - 1, heights.len());
    };
    (first.saturating_sub(1), (last + 2).min(heights.len()))
}

fn pieces_fingerprint(pieces: &[CommentaryPiece]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    pieces.len().hash(&mut hasher);
    for piece in pieces {
        match piece {
            CommentaryPiece::Text(text) => {
                0u8.hash(&mut hasher);
                text.hash(&mut hasher);
            }
            CommentaryPiece::Rich {
                text,
                italic,
                bold,
                underline,
            } => {
                2u8.hash(&mut hasher);
                text.hash(&mut hasher);
                italic.hash(&mut hasher);
                bold.hash(&mut hasher);
                underline.hash(&mut hasher);
            }
            CommentaryPiece::Heading(text) => {
                3u8.hash(&mut hasher);
                text.hash(&mut hasher);
            }
            CommentaryPiece::Break => {
                4u8.hash(&mut hasher);
            }
            CommentaryPiece::ParagraphBreak => {
                5u8.hash(&mut hasher);
            }
            CommentaryPiece::HeadingBreak => {
                6u8.hash(&mut hasher);
            }
            CommentaryPiece::Link {
                label,
                book,
                chapter,
                verse,
            } => {
                1u8.hash(&mut hasher);
                label.hash(&mut hasher);
                book.hash(&mut hasher);
                chapter.hash(&mut hasher);
                verse.hash(&mut hasher);
            }
        }
    }
    hasher.finish()
}

fn commentary_plain(text: &str) -> String {
    graphe_domain::commentary_html::plain_text(text)
}

pub(crate) fn anchor_for_verse(anchors: &[(i64, i64, usize)], verse: i64) -> Option<usize> {
    anchors
        .iter()
        .filter(|(from, to, _)| verse >= *from && verse <= *to)
        .min_by_key(|(from, to, _)| to - from)
        .map(|(_, _, index)| *index)
}

fn pieces_from_entries(
    entries: &[graphe_domain::model::CommentaryEntry],
    matcher: &graphe_domain::commentary_ref::ReferenceMatcher,
    chapter: i64,
) -> (Vec<CommentaryPiece>, Vec<(i64, i64, usize)>) {
    let mut pieces = Vec::new();
    let mut anchors = Vec::new();
    let mut chars = 0usize;
    for entry in entries {
        if !pieces.is_empty() {
            pieces.push(CommentaryPiece::HeadingBreak);
            chars += 2;
        }
        let end = entry.verse_to.unwrap_or(entry.verse_from);
        anchors.push((entry.verse_from, end, chars));
        let heading = if end > entry.verse_from {
            format!("{}-{end}", entry.verse_from)
        } else {
            entry.verse_from.to_string()
        };
        chars += heading.chars().count();
        pieces.push(CommentaryPiece::Heading(heading));
        pieces.push(CommentaryPiece::ParagraphBreak);
        chars += 2;
        let runs =
            graphe_domain::commentary_html::render_commentary_html(&entry.text, Some(matcher));
        let mut at_break = true;
        for run in runs {
            match run {
                graphe_domain::commentary_html::CommentaryRun::Break(kind) => {
                    let piece = match kind {
                        graphe_domain::commentary_html::BreakKind::Line => CommentaryPiece::Break,
                        graphe_domain::commentary_html::BreakKind::Paragraph => {
                            CommentaryPiece::ParagraphBreak
                        }
                        graphe_domain::commentary_html::BreakKind::Heading => {
                            CommentaryPiece::HeadingBreak
                        }
                    };
                    chars += piece_char_len(&piece);
                    pieces.push(piece);
                    at_break = true;
                }
                // Item separation comes from the breaks around it; the item
                // marker itself only matters to the dictionary layout.
                graphe_domain::commentary_html::CommentaryRun::ListItem { .. } => {}
                graphe_domain::commentary_html::CommentaryRun::Text {
                    text,
                    italic,
                    bold,
                    underline,
                } => {
                    if at_break {
                        note_body_anchor(&text, chars, chapter, &mut anchors);
                    }
                    at_break = false;
                    chars += text.chars().count();
                    if italic || bold || underline {
                        pieces.push(CommentaryPiece::Rich {
                            text,
                            italic,
                            bold,
                            underline,
                        });
                    } else {
                        pieces.push(CommentaryPiece::Text(text));
                    }
                }
                graphe_domain::commentary_html::CommentaryRun::Label { text } => {
                    at_break = false;
                    chars += text.chars().count();
                    pieces.push(CommentaryPiece::Heading(text));
                }
                graphe_domain::commentary_html::CommentaryRun::DictLink { label, .. } => {
                    at_break = false;
                    chars += label.chars().count();
                    pieces.push(CommentaryPiece::Text(label));
                }
                graphe_domain::commentary_html::CommentaryRun::Link {
                    label,
                    book,
                    chapter,
                    verse,
                    ..
                } => {
                    at_break = false;
                    chars += label.chars().count();
                    pieces.push(CommentaryPiece::Link {
                        label,
                        book,
                        chapter,
                        verse,
                    });
                }
            }
        }
    }
    (pieces, anchors)
}

fn note_body_anchor(text: &str, chars: usize, chapter: i64, anchors: &mut Vec<(i64, i64, usize)>) {
    let Some(leading) =
        graphe_domain::commentary_ref::parse_leading_reference_from_plain_text(Some(text))
    else {
        return;
    };
    if leading.chapter != chapter {
        return;
    }
    anchors.push((leading.verse_from, leading.verse_to, chars));
}

fn text_format(size: f32, color: egui::Color32) -> egui::TextFormat {
    egui::TextFormat {
        font_id: egui::FontId::proportional(size),
        color,
        ..Default::default()
    }
}

fn push_chars(
    job: &mut egui::text::LayoutJob,
    chars: &mut usize,
    text: &str,
    format: egui::TextFormat,
    hebrew: Option<&egui::FontFamily>,
) {
    crate::paint::append_bidi_runs(job, chars, text, 0.0, format, hebrew);
}

fn push_chars_leading(
    job: &mut egui::text::LayoutJob,
    chars: &mut usize,
    text: &str,
    leading: f32,
    format: egui::TextFormat,
    hebrew: Option<&egui::FontFamily>,
) {
    crate::paint::append_bidi_runs(job, chars, text, leading, format, hebrew);
}

fn verse_layout_key(spans: &[VerseSpan], text_width: f32, font: f32, palette: &UiPalette) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (text_width.round() as i32).hash(&mut hasher);
    font.to_bits().hash(&mut hasher);
    palette.ui_text.hash(&mut hasher);
    palette.ui_text_subtle.hash(&mut hasher);
    palette.ui_text_muted.hash(&mut hasher);
    palette.ui_jesus_words.hash(&mut hasher);
    for span in spans {
        match span {
            VerseSpan::Text(text) => {
                0u8.hash(&mut hasher);
                text.hash(&mut hasher);
            }
            VerseSpan::Strong {
                display,
                morph,
                lemma,
            } => {
                1u8.hash(&mut hasher);
                display.hash(&mut hasher);
                morph.hash(&mut hasher);
                lemma.hash(&mut hasher);
            }
            VerseSpan::Annotation {
                original,
                transliteration,
                pronunciation,
                glosses,
                references,
            } => {
                2u8.hash(&mut hasher);
                original.hash(&mut hasher);
                transliteration.hash(&mut hasher);
                pronunciation.hash(&mut hasher);
                glosses.hash(&mut hasher);
                references.hash(&mut hasher);
            }
            VerseSpan::Footnote(note) => {
                3u8.hash(&mut hasher);
                note.hash(&mut hasher);
            }
            VerseSpan::Jesus(text) => {
                4u8.hash(&mut hasher);
                text.hash(&mut hasher);
            }
        }
    }
    hasher.finish()
}

const RTL_VERSE_PAD_LEFT: f32 = 8.0;

fn paint_verse_number(
    ui: &egui::Ui,
    rect: egui::Rect,
    layout: &VerseLayout,
    verse: i64,
    font: f32,
    color: egui::Color32,
) -> egui::Rect {
    let (anchor, align) = if layout.galley.job.halign == egui::Align::RIGHT {
        (
            rect.right_top() + egui::vec2(-8.0, 4.0),
            egui::Align2::RIGHT_TOP,
        )
    } else {
        (
            rect.left_top() + egui::vec2(8.0, 4.0),
            egui::Align2::LEFT_TOP,
        )
    };
    let label = verse.to_string();
    let mut id = egui::FontId::proportional(font * 0.8);
    // Leave a gap before the text even for three-digit verse numbers at 28px.
    let available = VERSE_NUM_W - 10.0;
    let width = ui
        .painter()
        .layout_no_wrap(label.clone(), id.clone(), color)
        .size()
        .x;
    if width > available {
        id.size *= available / width;
    }
    ui.painter().text(anchor, align, label, id, color)
}

fn verse_galley_origin(rect: egui::Rect, text_width: f32, layout: &VerseLayout) -> egui::Pos2 {
    if layout.galley.job.halign == egui::Align::RIGHT {
        rect.left_top() + egui::vec2(text_width, 4.0)
    } else {
        rect.left_top() + egui::vec2(VERSE_NUM_W, 4.0)
    }
}

#[derive(Clone)]
struct RtlToken<M> {
    text: String,
    format: egui::TextFormat,
    dir: graphe_domain::bidi::RunDir,
    extra_gap: f32,
    is_strong: bool,
    width: f32,
    glyphs: usize,
    meta: Option<M>,
}

struct RtlCluster<M> {
    gap_before: Option<RtlToken<M>>,
    tokens: Vec<RtlToken<M>>,
}

#[derive(Clone)]
struct StrongMeta {
    display: String,
    morph: Option<String>,
    lemma: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LinkMeta {
    book: i64,
    chapter: i64,
    verse: Option<i64>,
}

fn measure_section(ui: &egui::Ui, text: &str, format: egui::TextFormat) -> (f32, usize) {
    if text.is_empty() {
        return (0.0, 0);
    }
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.break_on_newline = false;
    job.round_output_to_gui = false;
    job.append(text, 0.0, format);
    let galley = ui.painter().layout_job(job);
    let width = galley.rows.first().map_or(0.0, |row| row.size.x);
    let glyphs = galley.rows.first().map_or(0, |row| row.glyphs.len());
    (width, glyphs)
}

fn push_section(
    job: &mut egui::text::LayoutJob,
    text: &str,
    leading_space: f32,
    format: egui::TextFormat,
) {
    if text.is_empty() {
        return;
    }
    let start = egui::epaint::text::ByteIndex(job.text.len());
    job.text.push_str(text);
    let end = egui::epaint::text::ByteIndex(job.text.len());
    job.sections.push(egui::text::LayoutSection {
        leading_space,
        byte_range: start..end,
        format,
    });
}

fn make_rtl_token<M>(
    ui: &egui::Ui,
    text: String,
    format: egui::TextFormat,
    extra_gap: f32,
    is_strong: bool,
    meta: Option<M>,
) -> RtlToken<M> {
    let dir = graphe_domain::bidi::classify_run(&text);
    let (width, glyphs) = measure_section(ui, &text, format.clone());
    RtlToken {
        text,
        format,
        dir,
        extra_gap,
        is_strong,
        width,
        glyphs,
        meta,
    }
}

fn make_rtl_space<M>(
    ui: &egui::Ui,
    mut format: egui::TextFormat,
    extra_gap: f32,
    meta: Option<M>,
) -> RtlToken<M> {
    format.extra_letter_spacing = 0.0;
    make_rtl_token(ui, " ".into(), format, extra_gap, false, meta)
}

fn push_rtl_word_runs<M: Clone>(
    ui: &egui::Ui,
    out: &mut Vec<RtlToken<M>>,
    word: &str,
    format: &egui::TextFormat,
    hebrew: Option<&egui::FontFamily>,
    meta: Option<M>,
) {
    if word.is_empty() {
        return;
    }
    if let Some(family) = hebrew.filter(|_| graphe_domain::bidi::contains_hebrew(word)) {
        for (run, is_hebrew) in graphe_domain::bidi::split_script_runs(word) {
            if run.is_empty() {
                continue;
            }
            let mut run_fmt = format.clone();
            if is_hebrew {
                run_fmt.font_id.family = family.clone();
                run_fmt.extra_letter_spacing = 0.0;
            }
            out.push(make_rtl_token(
                ui,
                run.to_string(),
                run_fmt,
                0.0,
                false,
                meta.clone(),
            ));
        }
    } else {
        out.push(make_rtl_token(
            ui,
            word.to_string(),
            format.clone(),
            0.0,
            false,
            meta,
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn push_rtl_text_clusters<M: Clone>(
    ui: &egui::Ui,
    clusters: &mut Vec<RtlCluster<M>>,
    current: &mut Vec<RtlToken<M>>,
    pending_gap: &mut Option<RtlToken<M>>,
    text: &str,
    format: &egui::TextFormat,
    space_format: &egui::TextFormat,
    hebrew: Option<&egui::FontFamily>,
    meta: Option<M>,
) {
    let shown = graphe_domain::bidi::display_text(text);
    let shown = shown.as_ref();
    if shown.is_empty() {
        return;
    }
    let mut seen_non_ws = false;
    let mut chars = shown.char_indices().peekable();
    while let Some(&(start, ch)) = chars.peek() {
        if ch.is_whitespace() {
            while let Some(&(_, next_ch)) = chars.peek() {
                if !next_ch.is_whitespace() {
                    break;
                }
                chars.next();
            }
            let has_more_non_ws = chars.peek().is_some();
            if !current.is_empty() {
                clusters.push(RtlCluster {
                    gap_before: pending_gap.take(),
                    tokens: std::mem::take(current),
                });
            }
            if !clusters.is_empty() && pending_gap.is_none() {
                let internal = seen_non_ws && has_more_non_ws;
                let (gap_fmt, gap_meta) = if internal && meta.is_some() {
                    (format.clone(), meta.clone())
                } else {
                    (space_format.clone(), None)
                };
                *pending_gap = Some(make_rtl_space(ui, gap_fmt, 0.0, gap_meta));
            }
        } else {
            seen_non_ws = true;
            let mut end = shown.len();
            while let Some(&(idx, next_ch)) = chars.peek() {
                if next_ch.is_whitespace() {
                    end = idx;
                    break;
                }
                chars.next();
            }
            push_rtl_word_runs(ui, current, &shown[start..end], format, hebrew, meta.clone());
        }
    }
}

fn rtl_visual_line<M>(tokens: &[RtlToken<M>]) -> (Vec<usize>, Vec<f32>, f32) {
    let dirs: Vec<_> = tokens.iter().map(|tok| tok.dir).collect();
    let order = graphe_domain::bidi::rtl_visual_order(&dirs);
    let mut leadings = Vec::with_capacity(order.len());
    let mut width = 0.0f32;
    for (vis_idx, &tok_idx) in order.iter().enumerate() {
        let tok = &tokens[tok_idx];
        let leading = if vis_idx == 0 {
            0.0
        } else if tok.extra_gap > 0.0 {
            tok.extra_gap
        } else {
            let prev = &tokens[order[vis_idx - 1]];
            if prev.is_strong && !tok.text.trim().is_empty() {
                2.0
            } else {
                0.0
            }
        };
        let extra = if vis_idx > 0 {
            tok.format.extra_letter_spacing
        } else {
            0.0
        };
        leadings.push(leading);
        width += leading + extra + tok.width;
    }
    (order, leadings, width)
}

fn wrap_rtl_clusters<M: Clone>(
    clusters: Vec<RtlCluster<M>>,
    max_width: f32,
) -> Vec<Vec<RtlToken<M>>> {
    let mut lines: Vec<Vec<RtlToken<M>>> = Vec::new();
    let mut current: Vec<RtlToken<M>> = Vec::new();
    for cluster in clusters {
        if cluster.tokens.is_empty() {
            continue;
        }
        if current.is_empty() {
            current.extend(cluster.tokens);
            continue;
        }
        let mut candidate = current.clone();
        if let Some(gap) = &cluster.gap_before {
            candidate.push(gap.clone());
        }
        candidate.extend(cluster.tokens.iter().cloned());
        let (_, _, candidate_width) = rtl_visual_line(&candidate);
        if candidate_width <= max_width {
            current = candidate;
        } else {
            lines.push(std::mem::take(&mut current));
            current.extend(cluster.tokens);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn rtl_verse_layout(
    ui: &egui::Ui,
    spans: &[VerseSpan],
    text_width: f32,
    font: f32,
    palette: &UiPalette,
) -> VerseLayout {
    let wrap_width = (text_width - RTL_VERSE_PAD_LEFT).max(32.0);
    let mut body = text_format(font, paint::color(palette.ui_text));
    body.extra_letter_spacing = 0.45;
    let mut jesus_body = text_format(font, paint::color(palette.ui_jesus_words));
    jesus_body.extra_letter_spacing = 0.45;
    let mut strong_fmt = text_format(font * 0.5, paint::color(palette.ui_text_subtle));
    strong_fmt.valign = egui::Align::TOP;
    let note_fmt = text_format(font * 0.72, paint::color(palette.ui_text_muted));
    let space_fmt = text_format(font, paint::color(palette.ui_text));
    let hebrew = crate::paint::hebrew_family(ui.ctx());

    let mut clusters: Vec<RtlCluster<StrongMeta>> = Vec::new();
    let mut current: Vec<RtlToken<StrongMeta>> = Vec::new();
    let mut pending_gap: Option<RtlToken<StrongMeta>> = None;

    for (index, span) in spans.iter().enumerate() {
        match span {
            VerseSpan::Text(text) => {
                push_rtl_text_clusters(
                    ui,
                    &mut clusters,
                    &mut current,
                    &mut pending_gap,
                    text,
                    &body,
                    &space_fmt,
                    hebrew.as_ref(),
                    None,
                );
                if needs_word_gap(span, spans.get(index + 1)) {
                    if !current.is_empty() {
                        clusters.push(RtlCluster {
                            gap_before: pending_gap.take(),
                            tokens: std::mem::take(&mut current),
                        });
                    }
                    if !clusters.is_empty() {
                        pending_gap = Some(make_rtl_space(ui, space_fmt.clone(), 0.0, None));
                    }
                }
            }
            VerseSpan::Jesus(text) => {
                push_rtl_text_clusters(
                    ui,
                    &mut clusters,
                    &mut current,
                    &mut pending_gap,
                    text,
                    &jesus_body,
                    &space_fmt,
                    hebrew.as_ref(),
                    None,
                );
                if needs_word_gap(span, spans.get(index + 1)) {
                    if !current.is_empty() {
                        clusters.push(RtlCluster {
                            gap_before: pending_gap.take(),
                            tokens: std::mem::take(&mut current),
                        });
                    }
                    if !clusters.is_empty() {
                        pending_gap = Some(make_rtl_space(ui, space_fmt.clone(), 0.0, None));
                    }
                }
            }
            VerseSpan::Strong {
                display,
                morph,
                lemma,
            } => {
                if display.is_empty() {
                    continue;
                }
                current.push(make_rtl_token(
                    ui,
                    display.clone(),
                    strong_fmt.clone(),
                    0.0,
                    true,
                    Some(StrongMeta {
                        display: display.clone(),
                        morph: morph.clone(),
                        lemma: lemma.clone(),
                    }),
                ));
                if gap_after_strong(spans.get(index + 1)) {
                    clusters.push(RtlCluster {
                        gap_before: pending_gap.take(),
                        tokens: std::mem::take(&mut current),
                    });
                    pending_gap = Some(make_rtl_space(ui, space_fmt.clone(), 3.0, None));
                }
            }
            VerseSpan::Annotation {
                original,
                transliteration,
                pronunciation,
                glosses,
                references,
            } => {
                let mut notes = Vec::new();
                if let Some(value) = original {
                    notes.push(value.clone());
                }
                if let Some(value) = transliteration {
                    notes.push(value.clone());
                }
                if let Some(value) = pronunciation {
                    notes.push(value.clone());
                }
                notes.extend(glosses.clone());
                notes.extend(references.clone());
                if !notes.is_empty() {
                    if !current.is_empty() {
                        clusters.push(RtlCluster {
                            gap_before: pending_gap.take(),
                            tokens: std::mem::take(&mut current),
                        });
                    }
                    if !clusters.is_empty() && pending_gap.is_none() {
                        pending_gap = Some(make_rtl_space(ui, note_fmt.clone(), 0.0, None));
                    }
                    push_rtl_text_clusters(
                        ui,
                        &mut clusters,
                        &mut current,
                        &mut pending_gap,
                        &notes.join(" · "),
                        &note_fmt,
                        &note_fmt,
                        hebrew.as_ref(),
                        None,
                    );
                }
            }
            VerseSpan::Footnote(note) => {
                if !note.trim().is_empty() {
                    if !current.is_empty() {
                        clusters.push(RtlCluster {
                            gap_before: pending_gap.take(),
                            tokens: std::mem::take(&mut current),
                        });
                    }
                    if !clusters.is_empty() && pending_gap.is_none() {
                        pending_gap = Some(make_rtl_space(ui, note_fmt.clone(), 0.0, None));
                    }
                    push_rtl_text_clusters(
                        ui,
                        &mut clusters,
                        &mut current,
                        &mut pending_gap,
                        note,
                        &note_fmt,
                        &note_fmt,
                        hebrew.as_ref(),
                        None,
                    );
                }
            }
        }
    }
    if !current.is_empty() {
        clusters.push(RtlCluster {
            gap_before: pending_gap.take(),
            tokens: current,
        });
    }

    // A word and its tags must stay on one line. Only shrink a group
    // when even an empty line cannot accommodate it.
    for cluster in &mut clusters {
        let (_, _, width) = rtl_visual_line(&cluster.tokens);
        if width > wrap_width {
            let scale = (wrap_width - 3.0) / width;
            for token in &mut cluster.tokens {
                token.format.font_id.size *= scale;
                (token.width, token.glyphs) =
                    measure_section(ui, &token.text, token.format.clone());
            }
        }
    }
    let lines = wrap_rtl_clusters(clusters, wrap_width);
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.break_on_newline = true;
    job.halign = egui::Align::RIGHT;

    let mut glyph_cursor = 0usize;
    let mut strongs = Vec::new();
    for (line_idx, line) in lines.iter().enumerate() {
        if line_idx > 0 {
            push_section(&mut job, "\n", 0.0, space_fmt.clone());
            glyph_cursor += 1;
        }
        let (order, leadings, _) = rtl_visual_line(line);
        for (vis_idx, &tok_idx) in order.iter().enumerate() {
            let tok = &line[tok_idx];
            let start = glyph_cursor;
            push_section(&mut job, &tok.text, leadings[vis_idx], tok.format.clone());
            glyph_cursor += tok.glyphs;
            if let Some(meta) = &tok.meta {
                strongs.push(StrongHit {
                    start,
                    end: glyph_cursor,
                    display: meta.display.clone(),
                    morph: meta.morph.clone(),
                    lemma: meta.lemma.clone(),
                });
            }
        }
    }

    let galley = ui.painter().layout_job(job);
    VerseLayout { galley, strongs }
}

fn verse_layout(
    ui: &egui::Ui,
    spans: &[VerseSpan],
    text_width: f32,
    font: f32,
    palette: &UiPalette,
) -> VerseLayout {
    if graphe_domain::bidi::is_rtl_verse(spans) {
        return rtl_verse_layout(ui, spans, text_width, font, palette);
    }
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = text_width;
    job.break_on_newline = true;
    let mut chars = 0usize;
    let mut strongs = Vec::new();
    // Electron `.strongs` is 0.5em, raised, with 2px on the left and a word space after.
    let mut body = text_format(font, paint::color(palette.ui_text));
    body.extra_letter_spacing = 0.45;
    let mut jesus_body = text_format(font, paint::color(palette.ui_jesus_words));
    jesus_body.extra_letter_spacing = 0.45;
    let mut strong_fmt = text_format(font * 0.5, paint::color(palette.ui_text_subtle));
    strong_fmt.valign = egui::Align::TOP;
    let note_fmt = text_format(font * 0.72, paint::color(palette.ui_text_muted));
    let hebrew = crate::paint::hebrew_family(ui.ctx());
    // Strong's offsets index shaped glyphs. Combining marks and ligatures
    // can change their count. Skip the extra measurement for plain verses.
    let has_strongs = spans
        .iter()
        .any(|span| matches!(span, VerseSpan::Strong { .. }));
    let append = |job: &mut egui::text::LayoutJob, count: &mut usize, text: &str, format| {
        if has_strongs {
            push_chars_measured(ui, job, count, text, format, hebrew.as_ref());
        } else {
            push_chars(job, count, text, format, hebrew.as_ref());
        }
    };
    for (index, span) in spans.iter().enumerate() {
        match span {
            VerseSpan::Text(text) => {
                append(&mut job, &mut chars, text, body.clone());
                if needs_word_gap(span, spans.get(index + 1)) {
                    append(&mut job, &mut chars, " ", body.clone());
                }
            }
            VerseSpan::Jesus(text) => {
                append(&mut job, &mut chars, text, jesus_body.clone());
                if needs_word_gap(span, spans.get(index + 1)) {
                    append(&mut job, &mut chars, " ", jesus_body.clone());
                }
            }
            VerseSpan::Strong {
                display,
                morph,
                lemma,
            } => {
                if display.is_empty() {
                    continue;
                }
                let start = chars;
                chars += display.chars().count();
                job.append(display, 2.0, strong_fmt.clone());
                strongs.push(StrongHit {
                    start,
                    end: chars,
                    display: display.clone(),
                    morph: morph.clone(),
                    lemma: lemma.clone(),
                });
                if gap_after_strong(spans.get(index + 1)) {
                    // A little more than one word space, on the right of the number.
                    push_chars_leading(&mut job, &mut chars, " ", 3.0, body.clone(), None);
                }
            }
            VerseSpan::Annotation {
                original,
                transliteration,
                pronunciation,
                glosses,
                references,
            } => {
                let mut notes = Vec::new();
                if let Some(value) = original {
                    notes.push(value.clone());
                }
                if let Some(value) = transliteration {
                    notes.push(value.clone());
                }
                if let Some(value) = pronunciation {
                    notes.push(value.clone());
                }
                notes.extend(glosses.clone());
                notes.extend(references.clone());
                if !notes.is_empty() {
                    append(
                        &mut job,
                        &mut chars,
                        &format!(" {}", notes.join(" · ")),
                        note_fmt.clone(),
                    );
                }
            }
            VerseSpan::Footnote(note) => {
                append(&mut job, &mut chars, &format!(" {note}"), note_fmt.clone());
            }
        }
    }
    let galley = ui.painter().layout_job(job);
    VerseLayout { galley, strongs }
}

fn needs_word_gap(current: &VerseSpan, next: Option<&VerseSpan>) -> bool {
    let next_text = match (current, next) {
        (VerseSpan::Text(_), Some(VerseSpan::Jesus(next_text))) => next_text,
        (VerseSpan::Jesus(_), Some(VerseSpan::Text(next_text))) => next_text,
        _ => return false,
    };
    if let Some(ch) = next_text.chars().next() {
        ch.is_alphanumeric() || matches!(ch, '«' | '“' | '"' | '\'' | '‘')
    } else {
        false
    }
}

/// A word follows the number. Another number, or punctuation, stays closer: `G4228.`
fn gap_after_strong(next: Option<&VerseSpan>) -> bool {
    match next {
        Some(VerseSpan::Text(text)) | Some(VerseSpan::Jesus(text)) => {
            text.chars().next().is_some_and(|ch| ch.is_alphanumeric())
        }
        _ => false,
    }
}

fn row_height_from_galley(layout_height: f32, font: f32, ref_count: usize, wrap_width: f32) -> f32 {
    let text = layout_height.max(font * 0.8) + 8.0;
    let refs = if ref_count > 0 {
        let line_h = (font * 0.7).max(14.0) + 2.0;
        let approx_ref_w = (font * 3.6).max(48.0);
        let refs_per_line = ((wrap_width - VERSE_NUM_W).max(approx_ref_w) / approx_ref_w)
            .floor()
            .max(1.0);
        let lines = (ref_count as f32 / refs_per_line).ceil().max(1.0);
        lines * line_h + 2.0
    } else {
        0.0
    };
    text + refs + ROW_GAP
}

fn piece_has_rtl(piece: &CommentaryPiece) -> bool {
    match piece {
        CommentaryPiece::Text(text)
        | CommentaryPiece::Heading(text)
        | CommentaryPiece::Rich { text, .. }
        | CommentaryPiece::Link { label: text, .. } => {
            graphe_domain::bidi::direction_counts(text).0 > 0
        }
        CommentaryPiece::Break
        | CommentaryPiece::ParagraphBreak
        | CommentaryPiece::HeadingBreak => false,
    }
}

fn commentary_paragraph_is_rtl(pieces: &[CommentaryPiece]) -> bool {
    let mut rtl = 0usize;
    let mut ltr = 0usize;
    for piece in pieces {
        if let CommentaryPiece::Text(text)
        | CommentaryPiece::Heading(text)
        | CommentaryPiece::Rich { text, .. } = piece
        {
            let (r, l) = graphe_domain::bidi::direction_counts(text);
            rtl += r;
            ltr += l;
        }
    }
    if rtl == 0 && ltr == 0 {
        for piece in pieces {
            if let CommentaryPiece::Link { label, .. } = piece {
                let (r, l) = graphe_domain::bidi::direction_counts(label);
                rtl += r;
                ltr += l;
            }
        }
    }
    graphe_domain::bidi::predominantly_rtl(rtl, ltr)
}

#[allow(clippy::too_many_arguments)]
fn emit_rtl_commentary_paragraph(
    ui: &egui::Ui,
    job: &mut egui::text::LayoutJob,
    chars: &mut usize,
    links: &mut Vec<LinkHit>,
    pieces: &[CommentaryPiece],
    width: f32,
    body: &egui::TextFormat,
    link_fmt: &egui::TextFormat,
    heading: &egui::TextFormat,
    bold_family: &egui::FontFamily,
    bold_faces: bool,
    hebrew: Option<&egui::FontFamily>,
) {
    let mut clusters: Vec<RtlCluster<LinkMeta>> = Vec::new();
    let mut current: Vec<RtlToken<LinkMeta>> = Vec::new();
    let mut pending_gap: Option<RtlToken<LinkMeta>> = None;

    for piece in pieces {
        match piece {
            CommentaryPiece::Heading(text) => push_rtl_text_clusters(
                ui,
                &mut clusters,
                &mut current,
                &mut pending_gap,
                text,
                heading,
                body,
                hebrew,
                None,
            ),
            CommentaryPiece::Text(text) => push_rtl_text_clusters(
                ui,
                &mut clusters,
                &mut current,
                &mut pending_gap,
                text,
                body,
                body,
                hebrew,
                None,
            ),
            CommentaryPiece::Rich {
                text,
                italic,
                bold,
                underline,
            } => {
                let mut format = body.clone();
                format.italics = *italic;
                if *underline {
                    format.underline = egui::Stroke::new(1.0_f32, format.color);
                }
                if *bold && bold_faces {
                    format.font_id.family = bold_family.clone();
                }
                push_rtl_text_clusters(
                    ui,
                    &mut clusters,
                    &mut current,
                    &mut pending_gap,
                    text,
                    &format,
                    body,
                    hebrew,
                    None,
                );
            }
            CommentaryPiece::Link {
                label,
                book,
                chapter,
                verse,
            } => {
                let meta = LinkMeta {
                    book: *book,
                    chapter: *chapter,
                    verse: *verse,
                };
                push_rtl_text_clusters(
                    ui,
                    &mut clusters,
                    &mut current,
                    &mut pending_gap,
                    label,
                    link_fmt,
                    body,
                    hebrew,
                    Some(meta),
                );
            }
            CommentaryPiece::Break
            | CommentaryPiece::ParagraphBreak
            | CommentaryPiece::HeadingBreak => {}
        }
    }
    if !current.is_empty() {
        clusters.push(RtlCluster {
            gap_before: pending_gap.take(),
            tokens: current,
        });
    }

    let lines = wrap_rtl_clusters(clusters, (width - 1.0).max(1.0));
    for (line_idx, line) in lines.iter().enumerate() {
        if line_idx > 0 {
            push_section(job, "\n", 0.0, body.clone());
            *chars += 1;
        }
        let (order, mut leadings, line_width) = rtl_visual_line(line);
        if let Some(first) = leadings.first_mut() {
            *first += (width - line_width - 1.0).floor().max(0.0);
        }
        for (vis_idx, &tok_idx) in order.iter().enumerate() {
            let tok = &line[tok_idx];
            let start = *chars;
            push_section(job, &tok.text, leadings[vis_idx], tok.format.clone());
            *chars += tok.glyphs;
            if let Some(meta) = tok.meta {
                if let Some(prev) = links.last_mut() {
                    if prev.end == start
                        && prev.book == meta.book
                        && prev.chapter == meta.chapter
                        && prev.verse == meta.verse
                    {
                        prev.end = *chars;
                        continue;
                    }
                }
                links.push(LinkHit {
                    start,
                    end: *chars,
                    book: meta.book,
                    chapter: meta.chapter,
                    verse: meta.verse,
                });
            }
        }
    }
}

fn push_chars_measured(
    ui: &egui::Ui,
    job: &mut egui::text::LayoutJob,
    chars: &mut usize,
    text: &str,
    format: egui::TextFormat,
    hebrew: Option<&egui::FontFamily>,
) {
    if text.is_empty() {
        return;
    }
    let shown = graphe_domain::bidi::display_text(text);
    let shown = shown.as_ref();
    if graphe_domain::bidi::contains_hebrew(shown) {
        for (run, is_hebrew) in graphe_domain::bidi::split_script_runs(shown) {
            if run.is_empty() {
                continue;
            }
            let mut run_fmt = format.clone();
            if is_hebrew {
                if let Some(family) = hebrew {
                    run_fmt.font_id.family = family.clone();
                }
                run_fmt.extra_letter_spacing = 0.0;
            }
            let (_, glyphs) = measure_section(ui, run, run_fmt.clone());
            push_section(job, run, 0.0, run_fmt);
            *chars += glyphs;
        }
    } else {
        let (_, glyphs) = measure_section(ui, shown, format.clone());
        push_section(job, shown, 0.0, format);
        *chars += glyphs;
    }
}

fn push_commentary_break(
    job: &mut egui::text::LayoutJob,
    chars: &mut usize,
    piece: &CommentaryPiece,
    font: f32,
    text_color: egui::Color32,
    body: &egui::TextFormat,
    unmerged: bool,
) {
    let mut emit = |fmt: egui::TextFormat| {
        if unmerged {
            push_section(job, "\n", 0.0, fmt);
            *chars += 1;
        } else {
            push_chars(job, chars, "\n", fmt, None);
        }
    };
    match piece {
        CommentaryPiece::Break => emit(body.clone()),
        CommentaryPiece::ParagraphBreak => {
            emit(body.clone());
            emit(text_format((font * 0.45).max(6.0), text_color));
        }
        CommentaryPiece::HeadingBreak => {
            emit(body.clone());
            emit(text_format((font * 0.65).max(8.0), text_color));
        }
        _ => {}
    }
}

pub(crate) fn commentary_layout(
    ui: &egui::Ui,
    pieces: &[CommentaryPiece],
    width: f32,
    font: f32,
    text_color: egui::Color32,
    link_color: egui::Color32,
) -> (Arc<egui::Galley>, Vec<LinkHit>) {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    job.break_on_newline = true;
    let mut chars = 0usize;
    let mut links = Vec::new();
    let body = text_format(font, text_color);
    let mut link_fmt = text_format(font, link_color);
    link_fmt.underline = egui::Stroke::new(1.0_f32, link_color);
    let mut heading = text_format(font * 0.85, link_color);
    heading.extra_letter_spacing = 0.2;
    let bold_family = egui::FontFamily::Name(crate::paint::BOLD_FAMILY.into());
    let bold_faces = crate::paint::has_bold_family(ui.ctx());
    let hebrew = crate::paint::hebrew_family(ui.ctx());

    let has_rtl = pieces.iter().any(piece_has_rtl);
    if !has_rtl {
        for piece in pieces {
            match piece {
                CommentaryPiece::Break
                | CommentaryPiece::ParagraphBreak
                | CommentaryPiece::HeadingBreak => {
                    push_commentary_break(&mut job, &mut chars, piece, font, text_color, &body, false);
                }
                CommentaryPiece::Heading(text) => {
                    push_chars(&mut job, &mut chars, text, heading.clone(), hebrew.as_ref())
                }
                CommentaryPiece::Text(text) => {
                    push_chars(&mut job, &mut chars, text, body.clone(), hebrew.as_ref())
                }
                CommentaryPiece::Rich {
                    text,
                    italic,
                    bold,
                    underline,
                } => {
                    let mut format = body.clone();
                    format.italics = *italic;
                    if *underline {
                        format.underline = egui::Stroke::new(1.0_f32, format.color);
                    }
                    if *bold && bold_faces {
                        format.font_id.family = bold_family.clone();
                    }
                    push_chars(&mut job, &mut chars, text, format, hebrew.as_ref());
                }
                CommentaryPiece::Link {
                    label,
                    book,
                    chapter,
                    verse,
                } => {
                    let start = chars;
                    push_chars(&mut job, &mut chars, label, link_fmt.clone(), hebrew.as_ref());
                    links.push(LinkHit {
                        start,
                        end: chars,
                        book: *book,
                        chapter: *chapter,
                        verse: *verse,
                    });
                }
            }
        }
        return (ui.painter().layout_job(job), links);
    }

    let mut paragraph: Vec<CommentaryPiece> = Vec::new();
    let flush = |para: &mut Vec<CommentaryPiece>,
                 job: &mut egui::text::LayoutJob,
                 chars: &mut usize,
                 links: &mut Vec<LinkHit>| {
        if para.is_empty() {
            return;
        }
        if commentary_paragraph_is_rtl(para) {
            emit_rtl_commentary_paragraph(
                ui,
                job,
                chars,
                links,
                para,
                width,
                &body,
                &link_fmt,
                &heading,
                &bold_family,
                bold_faces,
                hebrew.as_ref(),
            );
        } else {
            for item in para.iter() {
                match item {
                    CommentaryPiece::Heading(text) => {
                        push_chars_measured(ui, job, chars, text, heading.clone(), hebrew.as_ref())
                    }
                    CommentaryPiece::Text(text) => {
                        push_chars_measured(ui, job, chars, text, body.clone(), hebrew.as_ref())
                    }
                    CommentaryPiece::Rich {
                        text,
                        italic,
                        bold,
                        underline,
                    } => {
                        let mut format = body.clone();
                        format.italics = *italic;
                        if *underline {
                            format.underline = egui::Stroke::new(1.0_f32, format.color);
                        }
                        if *bold && bold_faces {
                            format.font_id.family = bold_family.clone();
                        }
                        push_chars_measured(ui, job, chars, text, format, hebrew.as_ref());
                    }
                    CommentaryPiece::Link {
                        label,
                        book,
                        chapter,
                        verse,
                    } => {
                        let start = *chars;
                        push_chars_measured(
                            ui,
                            job,
                            chars,
                            label,
                            link_fmt.clone(),
                            hebrew.as_ref(),
                        );
                        links.push(LinkHit {
                            start,
                            end: *chars,
                            book: *book,
                            chapter: *chapter,
                            verse: *verse,
                        });
                    }
                    CommentaryPiece::Break
                    | CommentaryPiece::ParagraphBreak
                    | CommentaryPiece::HeadingBreak => {}
                }
            }
        }
        para.clear();
    };

    for piece in pieces {
        match piece {
            CommentaryPiece::Break
            | CommentaryPiece::ParagraphBreak
            | CommentaryPiece::HeadingBreak => {
                flush(&mut paragraph, &mut job, &mut chars, &mut links);
                push_commentary_break(&mut job, &mut chars, piece, font, text_color, &body, true);
            }
            CommentaryPiece::Text(text) if text.contains('\n') => {
                for (idx, line) in text.split('\n').enumerate() {
                    if idx > 0 {
                        flush(&mut paragraph, &mut job, &mut chars, &mut links);
                        push_commentary_break(
                            &mut job,
                            &mut chars,
                            &CommentaryPiece::Break,
                            font,
                            text_color,
                            &body,
                            true,
                        );
                    }
                    if !line.is_empty() {
                        paragraph.push(CommentaryPiece::Text(line.to_string()));
                    }
                }
            }
            CommentaryPiece::Heading(text) if text.contains('\n') => {
                for (idx, line) in text.split('\n').enumerate() {
                    if idx > 0 {
                        flush(&mut paragraph, &mut job, &mut chars, &mut links);
                        push_commentary_break(
                            &mut job,
                            &mut chars,
                            &CommentaryPiece::Break,
                            font,
                            text_color,
                            &body,
                            true,
                        );
                    }
                    if !line.is_empty() {
                        paragraph.push(CommentaryPiece::Heading(line.to_string()));
                    }
                }
            }
            CommentaryPiece::Rich {
                text,
                italic,
                bold,
                underline,
            } if text.contains('\n') => {
                for (idx, line) in text.split('\n').enumerate() {
                    if idx > 0 {
                        flush(&mut paragraph, &mut job, &mut chars, &mut links);
                        push_commentary_break(
                            &mut job,
                            &mut chars,
                            &CommentaryPiece::Break,
                            font,
                            text_color,
                            &body,
                            true,
                        );
                    }
                    if !line.is_empty() {
                        paragraph.push(CommentaryPiece::Rich {
                            text: line.to_string(),
                            italic: *italic,
                            bold: *bold,
                            underline: *underline,
                        });
                    }
                }
            }
            other => paragraph.push(other.clone()),
        }
    }
    flush(&mut paragraph, &mut job, &mut chars, &mut links);
    (ui.painter().layout_job(job), links)
}

fn char_index_at(galley: &egui::Galley, origin: egui::Pos2, pos: egui::Pos2) -> Option<usize> {
    let local = pos - origin;
    let cursor = egui::pos2(local.x, local.y);
    if !galley.rect.expand(3.0).contains(cursor) {
        return None;
    }
    let hit_row = galley
        .rows
        .iter()
        .find(|row| local.y >= row.min_y() - 3.0 && local.y <= row.max_y() + 3.0)?;
    let content_min_x = hit_row.pos.x
        + hit_row
            .glyphs
            .first()
            .map_or(0.0, |glyph| glyph.pos.x);
    let content_max_x = hit_row.pos.x + hit_row.size.x;
    if local.x < content_min_x - 3.0 || local.x > content_max_x + 3.0 {
        return None;
    }
    Some(galley.cursor_from_pos(local).index.0)
}

fn strong_at(layout: &VerseLayout, origin: egui::Pos2, pos: egui::Pos2) -> Option<&StrongHit> {
    // A caret snaps to the next character on the right half of a digit.
    // Use the glyph under the pointer so the last digit is clickable too.
    let local = (pos - origin).to_pos2();
    let mut offset = 0;
    for row in &layout.galley.rows {
        if row.rect().contains(local) {
            let x = local.x - row.pos.x;
            let index = offset
                + row
                    .glyphs
                    .iter()
                    .position(|g| g.pos.x <= x && x < g.max_x())?;
            return layout
                .strongs
                .iter()
                .find(|hit| index >= hit.start && index < hit.end);
        }
        offset += row.glyphs.len() + usize::from(row.ends_with_newline);
    }
    None
}

pub(crate) fn link_at<'a>(
    galley: &egui::Galley,
    origin: egui::Pos2,
    links: &'a [LinkHit],
    pos: egui::Pos2,
) -> Option<&'a LinkHit> {
    let index = char_index_at(galley, origin, pos)?;
    links
        .iter()
        .find(|hit| index >= hit.start && index < hit.end)
}

#[cfg(test)]
mod tests {
    use super::{
        anchor_for_verse, pieces_from_entries, rows_prefix, verse_layout, visible_row_span,
        CommentaryPiece, VerseSpan,
    };
    use crate::RunTestUi;

    #[test]
    fn switching_back_to_a_chapter_reuses_its_row_heights() {
        let mut cache = super::ReadingCache::new();
        cache.set_heights("pane-1", 11, 400, 16.0, vec![10.0, 20.0]);
        cache.set_heights("pane-1", 22, 400, 16.0, vec![30.0]);
        let first = cache
            .prepare_heights("pane-1", 11, 400, 2, 16.0, false)
            .expect("the first study is still measured");
        assert!(!first.provisional);
        assert_eq!(first.heights, vec![10.0, 20.0]);
        let second = cache
            .prepare_heights("pane-1", 22, 400, 1, 16.0, false)
            .expect("the second study is still measured");
        assert_eq!(second.heights, vec![30.0]);
    }

    #[test]
    fn a_font_step_scales_row_heights_until_the_open_rows_are_measured() {
        let mut cache = super::ReadingCache::new();
        cache.set_heights("pane-1", 11, 400, 16.0, vec![20.0, 40.0]);
        let held = cache
            .prepare_heights("pane-1", 11, 400, 2, 32.0, false)
            .expect("scaled heights");
        assert!(held.provisional);
        assert_eq!(held.heights, vec![40.0, 80.0]);
        assert!(cache.update_height("pane-1", 0, 42.0, 32.0));
        assert!(!cache.update_height("pane-1", 1, 80.0, 32.0));
        let done = cache
            .prepare_heights("pane-1", 11, 400, 2, 32.0, false)
            .expect("measured heights");
        assert!(!done.provisional);
        assert_eq!(done.heights, vec![42.0, 80.0]);
    }

    #[test]
    fn a_width_drag_reuses_heights_without_storing_the_new_width() {
        let mut cache = super::ReadingCache::new();
        cache.set_heights("pane-1", 11, 400, 16.0, vec![20.0, 30.0]);
        let held = cache
            .prepare_heights("pane-1", 11, 420, 2, 16.0, true)
            .expect("the previous width");
        assert!(held.provisional);
        assert_eq!(held.heights, vec![20.0, 30.0]);
        assert!(cache.heights.get(&(11, 420)).is_none());
    }

    #[test]
    fn piece_span_covers_the_character_window() {
        let pieces = vec![
            CommentaryPiece::Text("abcd".into()),
            CommentaryPiece::Break,
            CommentaryPiece::Heading("xy".into()),
        ];
        assert_eq!(super::piece_char_total(&pieces), 7);
        assert_eq!(super::piece_span(&pieces, 0, 4), (0, 1));
        assert_eq!(super::piece_span(&pieces, 3, 6), (0, 3));
        assert_eq!(super::chars_before(&pieces, 1), 4);
        assert_eq!(super::estimated_text_height(0, 200.0, 16.0), 0.0);
    }

    #[test]
    fn split_limits_keep_a_readable_pane_inside_the_saved_range() {
        let (min_ratio, max_ratio) = super::split_ratio_limits(1000.0, 160.0);
        assert!((min_ratio - 0.16).abs() < 1e-4);
        assert!((max_ratio - 0.84).abs() < 1e-4);
        let (tight_min, tight_max) = super::split_ratio_limits(200.0, 160.0);
        assert!((tight_min - 0.5).abs() < 1e-4);
        assert!((tight_max - 0.5).abs() < 1e-4);
        assert!((super::clamp_split_ratio(0.02, 1000.0, 160.0) - 0.16).abs() < 1e-4);
        assert!((super::clamp_split_ratio(0.95, 1000.0, 160.0) - 0.84).abs() < 1e-4);
    }

    #[test]
    fn row_prefix_sums_only_the_rows_above() {
        assert_eq!(rows_prefix(&[10.0, 20.0, 30.0], 0), 0.0);
        assert_eq!(rows_prefix(&[10.0, 20.0, 30.0], 2), 30.0);
        assert_eq!(rows_prefix(&[10.0, 20.0, 30.0], 9), 60.0);
    }

    #[test]
    fn visible_rows_include_the_viewport_and_one_neighbor() {
        let heights = vec![10.0; 20];
        let (start, end) = visible_row_span(&heights, 0.0, 25.0, 55.0);
        assert_eq!(start, 1);
        assert_eq!(end, 7);
        assert!(end - start < heights.len());
    }

    #[test]
    fn visible_rows_stay_inside_a_short_chapter() {
        let heights = vec![20.0; 3];
        assert_eq!(visible_row_span(&heights, 8.0, 0.0, 40.0), (0, 3));
        assert_eq!(visible_row_span(&[], 0.0, 0.0, 40.0), (0, 0));
    }

    #[test]
    fn cross_references_follow_bible_order_without_duplicates() {
        let mut refs = vec![
            xref(650, 7, 27),
            xref(20, 29, 38),
            xref(40, 28, 24),
            xref(40, 28, 3),
            xref(20, 29, 38),
            xref(470, 1, 1),
        ];
        super::order_cross_refs(&mut refs);
        let order: Vec<_> = refs
            .iter()
            .map(|reference| {
                (
                    reference.book_to,
                    reference.chapter_to,
                    reference.verse_to_start,
                )
            })
            .collect();
        assert_eq!(
            order,
            vec![
                (20, 29, Some(38)),
                (40, 28, Some(3)),
                (40, 28, Some(24)),
                (470, 1, Some(1)),
                (650, 7, Some(27)),
            ]
        );
    }

    fn xref(book: i64, chapter: i64, verse: i64) -> super::CrossReference {
        super::CrossReference {
            verse: 1,
            verse_end: None,
            book_to: book,
            chapter_to: chapter,
            verse_to_start: Some(verse),
            verse_to_end: None,
            votes: Some(1),
        }
    }

    #[test]
    fn commentary_html_becomes_text_and_a_bible_link() {
        let matcher = graphe_domain::commentary_ref::build_reference_matcher(&[], &[]);
        let entries = vec![graphe_domain::model::CommentaryEntry {
            verse_from: 1,
            verse_to: Some(1),
            chapter_to: None,
            text: "<p><strong>Capítulo</strong> <em>Dez</em> <a class='bible' href='B:10 10:1'>Gênesis 10.1</a></p>".into(),
        }];
        let (pieces, anchors) = pieces_from_entries(&entries, &matcher, 10);
        let dumped: String = pieces
            .iter()
            .map(|piece| match piece {
                CommentaryPiece::Text(text)
                | CommentaryPiece::Heading(text)
                | CommentaryPiece::Rich { text, .. } => text.clone(),
                CommentaryPiece::Link { label, .. } => label.clone(),
                CommentaryPiece::Break => "\n".into(),
                CommentaryPiece::ParagraphBreak | CommentaryPiece::HeadingBreak => "\n\n".into(),
            })
            .collect();
        assert!(!dumped.contains('<'), "{dumped}");
        assert!(pieces.iter().any(|piece| matches!(
            piece,
            CommentaryPiece::Link {
                book: 10,
                chapter: 10,
                verse: Some(1),
                ..
            }
        )));
        assert_eq!(anchor_for_verse(&anchors, 1), Some(0));
    }

    #[test]
    fn commentary_bold_tags_stay_bold_in_pieces() {
        let matcher = graphe_domain::commentary_ref::build_reference_matcher(&[], &[]);
        let entries = vec![graphe_domain::model::CommentaryEntry {
            verse_from: 1,
            verse_to: Some(1),
            chapter_to: None,
            text: "<b>1</b> Estatísticas: <strong>5º livro</strong> da Bíblia.".into(),
        }];
        let (pieces, _) = pieces_from_entries(&entries, &matcher, 1);
        assert!(
            pieces.iter().any(|piece| matches!(
                piece,
                CommentaryPiece::Rich { text, bold: true, italic: false, .. } if text == "1"
            )),
            "the verse tag run keeps bold: {pieces:?}"
        );
        assert!(
            pieces.iter().any(|piece| matches!(
                piece,
                CommentaryPiece::Rich { text, bold: true, italic: false, .. } if text == "5º livro"
            )),
            "a <strong> sentence keeps bold: {pieces:?}"
        );
    }

    #[test]
    fn commentary_bold_pieces_lay_out_with_the_bold_family() {
        let ctx = egui::Context::default();
        crate::paint::install_fonts(&ctx);
        let bold_family = egui::FontFamily::Name(crate::paint::BOLD_FAMILY.into());
        let _ = ctx.run_test_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let pieces = vec![
                    CommentaryPiece::Text("plain ".into()),
                    CommentaryPiece::Rich {
                        text: "bold".into(),
                        italic: false,
                        bold: true,
                        underline: false,
                    },
                    CommentaryPiece::Rich {
                        text: "both".into(),
                        italic: true,
                        bold: true,
                        underline: false,
                    },
                ];
                let (galley, _) = super::commentary_layout(
                    ui,
                    &pieces,
                    330.0,
                    16.0,
                    egui::Color32::BLACK,
                    egui::Color32::BLUE,
                );
                let job = &*galley.job;
                let sections: Vec<_> = job
                    .sections
                    .iter()
                    .map(|section| {
                        (
                            &job.text[section.byte_range.start.0..section.byte_range.end.0],
                            &section.format,
                        )
                    })
                    .collect();
                let bold = sections
                    .iter()
                    .find(|(text, _)| *text == "bold")
                    .expect("the bold run keeps its own section");
                assert_eq!(bold.1.font_id.family, bold_family);
                let both = sections
                    .iter()
                    .find(|(text, _)| *text == "both")
                    .expect("the bold italic run keeps its own section");
                assert_eq!(both.1.font_id.family, bold_family);
                assert!(both.1.italics);
                let plain = sections
                    .iter()
                    .find(|(text, _)| *text == "plain ")
                    .expect("the plain run keeps its own section");
                assert_eq!(plain.1.font_id.family, egui::FontFamily::Proportional);
                assert!(!plain.1.italics);
            });
        });
    }

    #[test]
    fn commentary_bold_falls_back_to_the_regular_family_without_installed_fonts() {
        // A default context has no bold family; layout must not name it.
        let ctx = egui::Context::default();
        let _ = ctx.run_test_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let pieces = vec![CommentaryPiece::Rich {
                    text: "bold".into(),
                    italic: false,
                    bold: true,
                    underline: false,
                }];
                let (galley, _) = super::commentary_layout(
                    ui,
                    &pieces,
                    330.0,
                    16.0,
                    egui::Color32::BLACK,
                    egui::Color32::BLUE,
                );
                assert_eq!(galley.job.text, "bold");
                for section in &galley.job.sections {
                    assert_eq!(
                        section.format.font_id.family,
                        egui::FontFamily::Proportional
                    );
                }
            });
        });
    }

    #[test]
    fn strong_number_keeps_a_word_space_before_the_next_word() {
        let ctx = egui::Context::default();
        let _ = ctx.run_test_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let spans = vec![
                    VerseSpan::Text("diante".into()),
                    strong("G3588"),
                    strong("G3063"),
                    VerseSpan::Text("esperando".into()),
                    strong("G4228"),
                    VerseSpan::Text(".".into()),
                ];
                let palette = graphe_domain::theme::palette(false);
                let layout = verse_layout(ui, &spans, 480.0, 18.0, palette);
                assert_eq!(layout.galley.job.text, "dianteG3588G3063 esperandoG4228.");
                let strong = layout
                    .galley
                    .job
                    .sections
                    .iter()
                    .find(|section| section.format.font_id.size < 18.0)
                    .expect("a strong number");
                assert_eq!(strong.format.valign, egui::Align::TOP);
                assert!((strong.format.font_id.size - 9.0).abs() < 0.1);
                let word_y = glyph_y(&layout.galley, 'd');
                let number_y = glyph_y(&layout.galley, 'G');
                assert!(
                    number_y + 1.0 < word_y,
                    "the number sits above the word: number {number_y} word {word_y}"
                );
            });
        });
    }

    #[test]
    fn words_of_jesus_render_in_jesus_palette_color() {
        let ctx = egui::Context::default();
        let _ = ctx.run_test_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let spans = vec![
                    VerseSpan::Text("Ele disse:".into()),
                    VerseSpan::Jesus("Eu sou o caminho".into()),
                    VerseSpan::Text(".".into()),
                ];
                let light = graphe_domain::theme::palette(false);
                let layout_light = verse_layout(ui, &spans, 480.0, 18.0, light);
                assert_eq!(layout_light.galley.job.text, "Ele disse: Eu sou o caminho.");
                let text_section = &layout_light.galley.job.sections[0];
                let jesus_section = &layout_light.galley.job.sections[1];
                let period_section = &layout_light.galley.job.sections[2];
                assert_eq!(
                    text_section.format.color,
                    crate::paint::color(light.ui_text)
                );
                assert_eq!(
                    jesus_section.format.color,
                    crate::paint::color(light.ui_jesus_words)
                );
                assert_eq!(
                    period_section.format.color,
                    crate::paint::color(light.ui_text)
                );

                let dark = graphe_domain::theme::palette(true);
                let layout_dark = verse_layout(ui, &spans, 480.0, 18.0, dark);
                assert_eq!(
                    layout_dark.galley.job.sections[1].format.color,
                    crate::paint::color(dark.ui_jesus_words)
                );
            });
        });
    }

    fn strong(display: &str) -> VerseSpan {
        VerseSpan::Strong {
            display: display.into(),
            morph: None,
            lemma: None,
        }
    }

    fn glyph_y(galley: &egui::Galley, ch: char) -> f32 {
        for row in &galley.rows {
            for glyph in &row.glyphs {
                if glyph.chr == ch {
                    return glyph.pos.y;
                }
            }
        }
        panic!("missing {ch}");
    }

    #[test]
    fn commentary_paragraph_and_heading_breaks_add_vertical_spacing() {
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(480.0, 320.0),
        ));
        let _ = ctx.run_test_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let line = super::commentary_layout(
                    ui,
                    &[
                        CommentaryPiece::Text("Alpha".into()),
                        CommentaryPiece::Break,
                        CommentaryPiece::Text("Beta".into()),
                    ],
                    320.0,
                    20.0,
                    egui::Color32::BLACK,
                    egui::Color32::BLUE,
                )
                .0;
                let para = super::commentary_layout(
                    ui,
                    &[
                        CommentaryPiece::Text("Alpha".into()),
                        CommentaryPiece::ParagraphBreak,
                        CommentaryPiece::Text("Beta".into()),
                    ],
                    320.0,
                    20.0,
                    egui::Color32::BLACK,
                    egui::Color32::BLUE,
                )
                .0;
                let heading = super::commentary_layout(
                    ui,
                    &[
                        CommentaryPiece::Text("Alpha".into()),
                        CommentaryPiece::HeadingBreak,
                        CommentaryPiece::Text("Beta".into()),
                    ],
                    320.0,
                    20.0,
                    egui::Color32::BLACK,
                    egui::Color32::BLUE,
                )
                .0;
                assert!(para.rect.height() > line.rect.height());
                assert!(heading.rect.height() > para.rect.height());
            });
        });
    }

    fn row_glyph_x_range(galley: &egui::Galley, row_idx: usize, needle: &str) -> (f32, f32) {
        let row = &galley.rows[row_idx];
        let want: Vec<char> = needle.chars().collect();
        for start in 0..row.glyphs.len() {
            if start + want.len() > row.glyphs.len() {
                break;
            }
            if row.glyphs[start..start + want.len()]
                .iter()
                .zip(&want)
                .all(|(g, &c)| g.chr == c)
            {
                let min_x = row.pos.x + row.glyphs[start].pos.x;
                let max_x = row.pos.x + row.glyphs[start + want.len() - 1].max_x();
                return (min_x, max_x);
            }
        }
        let glyphs: Vec<char> = row.glyphs.iter().map(|g| g.chr).collect();
        panic!("missing {needle:?} in row {row_idx}: {glyphs:?}");
    }

    #[test]
    fn interlinear_strongs_follow_rendered_tags_after_pointed_hebrew() {
        let text = concat!(
            "<E>In the beginning<e><O> בְּרֵאשִׁ֖ית<o><T> bə·rê·šîṯ<t><S>7225</S>",
            "<E> God<e><O> אֱלֹהִ֑ים<o><T> ’ĕ·lō·hîm<t><S>430</S>",
            "<E> created<e><O> בָּרָ֣א<o><T> bā·rā<t><S>1254</S>",
            "<E> the heavens<e><O> הַשָּׁמַ֖יִם<o><T> haš·šā·ma·yim<t><S>8064</S>",
            "<E> the earth.<e><O> הָאָֽרֶץ׃<o><T> hā·’ā·reṣ<t><S>776</S>",
        );
        let (spans, _) = graphe_domain::markup::verse_spans(text, true, "H");
        let ctx = egui::Context::default();
        crate::paint::install_fonts(&ctx);
        let _ = ctx.run_test_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for width in [740.0, 320.0] {
                    let palette = graphe_domain::theme::palette(false);
                    let layout = verse_layout(ui, &spans, width, 20.0, palette);
                    let origin = egui::pos2(36.0, 4.0);
                    // Use the painted digits, independently of the saved hit offsets.
                    for code in ["H7225", "H430", "H1254", "H8064", "H776"] {
                        let (row, start) = layout
                            .galley
                            .rows
                            .iter()
                            .find_map(|row| {
                                row.glyphs
                                    .windows(code.len())
                                    .position(|glyphs| {
                                        glyphs.iter().map(|g| g.chr).eq(code.chars())
                                    })
                                    .map(|start| (row, start))
                            })
                            .unwrap();
                        for glyph in &row.glyphs[start..start + code.len()] {
                            let pos = origin
                                + row.pos.to_vec2()
                                + glyph.logical_rect().center().to_vec2();
                            assert_eq!(
                                super::strong_at(&layout, origin, pos)
                                    .map(|hit| hit.display.as_str()),
                                Some(code),
                                "{code} at {pos:?}, width {width}"
                            );
                        }
                    }
                }
            });
        });
    }

    #[test]
    fn narrow_hebrew_rows_keep_the_tag_visible_and_the_number_on_the_right() {
        let ctx = egui::Context::default();
        crate::paint::install_fonts(&ctx);
        let _ = ctx.run_test_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let palette = graphe_domain::theme::palette(false);
                let spans = [VerseSpan::Text("וַיִּֽהְי֤וּ".into()), strong("H1961")];
                let width = 72.0;
                let row = egui::Rect::from_min_size(
                    egui::pos2(10.0, 10.0),
                    egui::vec2(width + super::VERSE_NUM_W, 48.0),
                );
                let layout = verse_layout(ui, &spans, width, 24.0, palette);
                let origin = super::verse_galley_origin(row, width, &layout);
                let number =
                    super::paint_verse_number(ui, row, &layout, 178, 28.0, egui::Color32::WHITE);
                let body = layout.galley.rect.translate(origin.to_vec2());
                assert!(number.left() > body.right());
                assert!(body.left() >= row.left());
                let (left, right) = row_glyph_x_range(&layout.galley, 0, "H1961");
                let pos = egui::pos2(origin.x + (left + right) / 2.0, body.center().y);
                assert_eq!(
                    super::strong_at(&layout, origin, pos).map(|hit| hit.display.as_str()),
                    Some("H1961")
                );
            });
        });
    }

    #[test]
    fn hebrew_verse_with_strongs_flows_rtl_and_keeps_strongs_hits_accurate() {
        let ctx = egui::Context::default();
        crate::paint::install_fonts(&ctx);
        let _ = ctx.run_test_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let spans = vec![
                    VerseSpan::Text("בְּרֵאשִׁית".into()),
                    strong("H7225"),
                    VerseSpan::Text("בָּרָא".into()),
                    strong("H1254"),
                    VerseSpan::Text("אֱלֹהִים".into()),
                    strong("H430"),
                ];
                let palette = graphe_domain::theme::palette(false);
                let layout = verse_layout(ui, &spans, 520.0, 20.0, palette);
                assert_eq!(layout.galley.job.halign, egui::Align::RIGHT);
                assert_eq!(layout.galley.rows.len(), 1);
                assert!(
                    layout.galley.rect.right().abs() <= 1.0,
                    "RTL galley right-aligns to x=0: {:?}",
                    layout.galley.rect
                );

                // Visual left-to-right order must be: H430 אֱלֹהִים H1254 בָּרָא H7225 בְּרֵאשִׁית.
                let (h430_min, h430_max) = row_glyph_x_range(&layout.galley, 0, "H430");
                let (h1254_min, h1254_max) = row_glyph_x_range(&layout.galley, 0, "H1254");
                let (h7225_min, h7225_max) = row_glyph_x_range(&layout.galley, 0, "H7225");
                assert!(
                    h430_max < h1254_min && h1254_max < h7225_min,
                    "Strong's tags must flow right-to-left: H430=({h430_min}..{h430_max}), H1254=({h1254_min}..{h1254_max}), H7225=({h7225_min}..{h7225_max})"
                );
                // Internal LTR character order inside H7225: 'H' left of '7' left of '5'.
                let row = &layout.galley.rows[0];
                let h_glyph = row.glyphs.iter().find(|g| g.chr == 'H').unwrap();
                let five_glyph = row.glyphs.iter().rev().find(|g| g.chr == '5').unwrap();
                assert!(h_glyph.pos.x < five_glyph.pos.x);

                // Check strong_at hit-testing on every Strong's tag and miss in empty left margin.
                let row_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(556.0, 32.0));
                let origin = super::verse_galley_origin(row_rect, 520.0, &layout);
                assert_eq!(layout.strongs.len(), 3);
                for hit in &layout.strongs {
                    let start_rect = layout
                        .galley
                        .pos_from_cursor(egui::text::CCursor::new(hit.start));
                    let mid = origin + egui::vec2(start_rect.min.x + 6.0, start_rect.center().y);
                    let found = super::strong_at(&layout, origin, mid)
                        .unwrap_or_else(|| panic!("expected hit for {} at {mid:?}", hit.display));
                    assert_eq!(found.display, hit.display);
                }
                let empty_left = egui::pos2(row_rect.left() + 40.0, origin.y + 8.0);
                assert!(
                    super::strong_at(&layout, origin, empty_left).is_none(),
                    "empty space to the left of an RTL verse must not hit a Strong's tag"
                );
            });
        });
    }

    #[test]
    fn hebrew_verse_wraps_lines_in_logical_rtl_order_with_and_without_strongs() {
        let ctx = egui::Context::default();
        crate::paint::install_fonts(&ctx);
        let _ = ctx.run_test_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let palette = graphe_domain::theme::palette(false);
                // With Strong's: narrow width forces wrapping onto >= 2 rows.
                let spans = vec![
                    VerseSpan::Text("בְּרֵאשִׁית".into()),
                    strong("H7225"),
                    VerseSpan::Text("בָּרָא".into()),
                    strong("H1254"),
                    VerseSpan::Text("אֱלֹהִים".into()),
                    strong("H430"),
                    VerseSpan::Text("אֵת".into()),
                    strong("H853"),
                    VerseSpan::Text("הַשָּׁמַיִם".into()),
                    strong("H8064"),
                    VerseSpan::Text("וְאֵת".into()),
                    strong("H853"),
                    VerseSpan::Text("הָאָרֶץ׃".into()),
                    strong("H776"),
                ];
                let layout = verse_layout(ui, &spans, 260.0, 20.0, palette);
                assert!(
                    layout.galley.rows.len() >= 2,
                    "expected wrapped RTL lines, got {}",
                    layout.galley.rows.len()
                );
                // First word's Strong's tag (H7225) must be on row 0; last (H776) on the last row.
                let first_row_text = layout.galley.rows[0].text();
                let last_row_text = layout.galley.rows.last().unwrap().text();
                assert!(
                    first_row_text.contains("H7225"),
                    "row 0 must start with the beginning of the verse: {first_row_text:?}"
                );
                assert!(
                    last_row_text.contains("H776"),
                    "last row must contain the end of the verse: {last_row_text:?}"
                );
                for row in &layout.galley.rows {
                    assert!(
                        row.rect().right().abs() <= 1.5,
                        "every wrapped RTL row must right-align: {:?}",
                        row.rect()
                    );
                }

                // Hit-test the Strong's tag on the last wrapped row.
                let row_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(296.0, 120.0));
                let origin = super::verse_galley_origin(row_rect, 260.0, &layout);
                let last_hit = layout
                    .strongs
                    .iter()
                    .find(|hit| hit.display == "H776")
                    .expect("H776 hit");
                let pos = layout
                    .galley
                    .pos_from_cursor(egui::text::CCursor::new(last_hit.start));
                let click = origin + egui::vec2(pos.min.x + 6.0, pos.center().y);
                assert_eq!(
                    super::strong_at(&layout, origin, click).map(|h| h.display.as_str()),
                    Some("H776")
                );

                // Without Strong's (plain WLC): also wraps in logical RTL order.
                let plain_spans = vec![VerseSpan::Text(
                    "בְּרֵאשִׁית בָּרָא אֱלֹהִים אֵת הַשָּׁמַיִם וְאֵת הָאָרֶץ׃".into(),
                )];
                let plain = verse_layout(ui, &plain_spans, 220.0, 20.0, palette);
                assert_eq!(plain.galley.job.halign, egui::Align::RIGHT);
                assert!(plain.galley.rows.len() >= 2);
                assert!(
                    plain.galley.rows[0].text().contains('ב'),
                    "row 0 holds the start of the verse"
                );
                assert!(
                    plain.galley.rows.last().unwrap().text().contains('׃'),
                    "last row holds sof pasuq at the end of the verse"
                );
            });
        });
    }

    #[test]
    fn hebrew_commentary_paragraph_flows_rtl_and_keeps_links_clickable() {
        let ctx = egui::Context::default();
        crate::paint::install_fonts(&ctx);
        let _ = ctx.run_test_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let pieces = vec![
                    CommentaryPiece::Heading("1".into()),
                    CommentaryPiece::ParagraphBreak,
                    CommentaryPiece::Text("בְּרֵאשִׁית ".into()),
                    CommentaryPiece::Link {
                        label: "Gn 1:1".into(),
                        book: 10,
                        chapter: 1,
                        verse: Some(1),
                    },
                    CommentaryPiece::Text(" אָמַר רַבִּי".into()),
                    CommentaryPiece::ParagraphBreak,
                    CommentaryPiece::Text("אֱלֹהִים (Elohim) significa Deus em hebraico.".into()),
                ];
                let width = 480.0;
                let (galley, links) = super::commentary_layout(
                    ui,
                    &pieces,
                    width,
                    18.0,
                    egui::Color32::BLACK,
                    egui::Color32::BLUE,
                );
                assert_eq!(links.len(), 1);
                let hit = links[0];
                assert_eq!((hit.book, hit.chapter, hit.verse), (10, 1, Some(1)));

                // Find the Hebrew paragraph row (contains "Gn 1:1").
                let rtl_row_idx = galley
                    .rows
                    .iter()
                    .position(|row| row.text().contains("Gn"))
                    .expect("Hebrew commentary row with link");
                let rtl_row = &galley.rows[rtl_row_idx];
                // Right-aligned within width: first glyph starts well past x=0, right edge near width.
                let first_x = rtl_row.pos.x + rtl_row.glyphs.first().unwrap().pos.x;
                assert!(
                    first_x > 100.0,
                    "RTL commentary row should be right-aligned (first_x={first_x})"
                );
                assert!(
                    (rtl_row.pos.x + rtl_row.size.x - width).abs() <= 4.0,
                    "RTL commentary row right edge should sit near width={width}: {}",
                    rtl_row.pos.x + rtl_row.size.x
                );

                // Clicking the link succeeds; clicking empty space to the left misses.
                let link_rect = galley.pos_from_cursor(egui::text::CCursor::new(hit.start));
                let link_pos = egui::pos2(link_rect.min.x + 8.0, link_rect.center().y);
                let found = super::link_at(&galley, egui::Pos2::ZERO, &links, link_pos)
                    .expect("link_at must hit inline LTR link inside RTL commentary paragraph");
                assert_eq!((found.book, found.chapter, found.verse), (10, 1, Some(1)));

                let empty_left = egui::pos2(10.0, link_rect.center().y);
                assert!(
                    super::link_at(&galley, egui::Pos2::ZERO, &links, empty_left).is_none(),
                    "empty space left of RTL commentary paragraph must not hit link"
                );

                // Portuguese paragraph quoting a Hebrew word must stay left-aligned LTR.
                let ltr_row = galley
                    .rows
                    .iter()
                    .find(|row| row.text().contains("significa"))
                    .expect("Portuguese paragraph row");
                let ltr_first_x = ltr_row.pos.x + ltr_row.glyphs.first().unwrap().pos.x;
                assert!(
                    ltr_first_x < 4.0,
                    "LTR commentary paragraph quoting Hebrew must stay left-aligned (x={ltr_first_x})"
                );
            });
        });
    }
}
