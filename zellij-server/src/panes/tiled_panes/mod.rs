mod acme;
mod pane_resizer;
mod panes_to_hide;
mod stacked_panes;
mod tiled_pane_grid;

use crate::panes::kitty_graphics::KittyHostSupport;

#[cfg(test)]
#[path = "./unit/mock_pane.rs"]
mod pane_resizer_test_mock;

#[cfg(test)]
#[path = "./unit/pane_resizer_tests.rs"]
mod pane_resizer_tests;

use crate::resize_pty;
use acme::{
    acme_focus_target_after_removing_pane, acme_geometries_after_extracting_pane_to_new_column,
    acme_geometries_after_maximizing_pane, acme_geometries_after_minimizing_pane,
    acme_geometries_after_moving_pane_to_position, acme_geometries_after_removing_pane,
    acme_geometries_after_reordering_pane, acme_geometries_after_restoring_pane_rows,
    acme_geometries_after_swapping_column, acme_own_line_title_boundary_segments,
    acme_own_line_title_pane_ids, acme_pane_is_maximized, acme_panes_before_own_line_title,
    acme_previous_line_title_pane_ids, acme_rows_dimension, acme_title_pane_ids,
    equalized_acme_row_heights, equalized_lengths, percent_dimension, resize_acme_column_pane,
    AcmeColumn, AcmePaneGeometry, AcmePaneRowsSnapshot, ACME_BOUNDARY_COLOR,
    ACME_COLLAPSED_PANE_ROWS, ACME_TITLE_BUTTON_COLUMN_OFFSET,
};
use tiled_pane_grid::{split, TiledPaneGrid, RESIZE_PERCENT};

use crate::{
    background_jobs::BackgroundJob,
    os_input_output::ServerOsApi,
    output::Output,
    panes::{ActivePanes, PaneId, ReplacePaneResult},
    plugins::PluginInstruction,
    tab::{
        native_acme_tab_bar_enabled, native_acme_tiled_area_for_display_area,
        native_acme_viewport_for_display_area, pane_info_for_pane, pane_rect_for_pane, Pane, PaneEdge,
        MIN_TERMINAL_HEIGHT, MIN_TERMINAL_WIDTH,
    },
    thread_bus::ThreadSenders,
    ui::boundaries::Boundaries,
    ui::pane_boundaries_frame::pane_title_wrap_indicator_column,
    ui::pane_contents_and_ui::{PaneContentsAndUi, PaneFrameRenderOptions},
    ClientId,
};
pub use panes_to_hide::CoveredPanes;
use panes_to_hide::PanesToHide;
use stacked_panes::StackedPanes;
use zellij_utils::{
    data::{
        BorderStyle, BorderStyleOverride, Direction, InputMode, LineStyle, ModeInfo, PaneInfo,
        Resize, ResizeStrategy, Style, Styling,
    },
    errors::prelude::*,
    input::{
        command::RunCommand,
        layout::{Run, RunPluginOrAlias, SplitDirection},
        options::PaneFrameStyle,
    },
    pane_size::{Offset, PaneGeom, Size, SizeInPixels, Viewport},
    position::{Column, Line, Position},
};

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    time::Instant,
};

fn pane_content_offset(position_and_size: &PaneGeom, viewport: &Viewport) -> (usize, usize) {
    // (columns_offset, rows_offset)
    // if the pane is not on the bottom or right edge on the screen, we need to reserve one space
    // from its content to leave room for the boundary between it and the next pane (if it doesn't
    // draw its own frame)
    let columns_offset = if position_and_size.x + position_and_size.cols.as_usize() < viewport.cols
    {
        1
    } else {
        0
    };
    let rows_offset = if position_and_size.y + position_and_size.rows.as_usize() < viewport.rows {
        1
    } else {
        0
    };
    (columns_offset, rows_offset)
}

pub struct TiledPanes {
    pub panes: BTreeMap<PaneId, Box<dyn Pane>>,
    live_views: crate::pane_mirror::SharedLiveViews,
    display_area: Rc<RefCell<Size>>,
    viewport: Rc<RefCell<Viewport>>,
    connected_clients: Rc<RefCell<HashSet<ClientId>>>,
    connected_clients_in_app: Rc<RefCell<HashMap<ClientId, bool>>>, // bool -> is_web_client
    client_display_slots: Rc<RefCell<HashMap<ClientId, usize>>>,
    mode_info: Rc<RefCell<HashMap<ClientId, ModeInfo>>>,
    character_cell_size: Rc<RefCell<Option<SizeInPixels>>>,
    stacked_resize: Rc<RefCell<bool>>,
    reserved_top_rows: Rc<RefCell<HashMap<PaneId, usize>>>,
    default_mode: InputMode,
    style: Style,
    session_is_mirrored: bool,
    active_panes: ActivePanes,
    pane_frame_style: PaneFrameStyle,
    panes_to_hide: PanesToHide,
    fullscreen_is_active: Option<PaneId>,
    fullscreen_covers_ui: Rc<RefCell<bool>>,
    senders: ThreadSenders,
    window_title: Option<String>,
    client_id_to_boundaries: HashMap<ClientId, Boundaries>,
    tombstones_before_increase: Option<(PaneId, Vec<HashMap<PaneId, PaneGeom>>)>,
    tombstones_before_decrease: Option<(PaneId, Vec<HashMap<PaneId, PaneGeom>>)>,
    acme_rows_before_maximize: Option<AcmePaneRowsSnapshot>,
    uses_explicit_acme_placement: bool,
    dimmed_clients: HashSet<ClientId>,
    panes_with_logged_render_errors: HashSet<PaneId>,
}

impl TiledPanes {
    #[allow(clippy::too_many_arguments)]
    pub fn set_live_views(&mut self, live_views: crate::pane_mirror::SharedLiveViews) {
        self.live_views = live_views;
    }
    pub fn new(
        display_area: Rc<RefCell<Size>>,
        viewport: Rc<RefCell<Viewport>>,
        connected_clients: Rc<RefCell<HashSet<ClientId>>>,
        connected_clients_in_app: Rc<RefCell<HashMap<ClientId, bool>>>, // bool -> is_web_client
        client_display_slots: Rc<RefCell<HashMap<ClientId, usize>>>,
        mode_info: Rc<RefCell<HashMap<ClientId, ModeInfo>>>,
        character_cell_size: Rc<RefCell<Option<SizeInPixels>>>,
        stacked_resize: Rc<RefCell<bool>>,
        reserved_top_rows: Rc<RefCell<HashMap<PaneId, usize>>>,
        fullscreen_covers_ui: Rc<RefCell<bool>>,
        session_is_mirrored: bool,
        pane_frame_style: PaneFrameStyle,
        default_mode: InputMode,
        style: Style,
        os_api: Box<dyn ServerOsApi>,
        senders: ThreadSenders,
    ) -> Self {
        TiledPanes {
            panes: BTreeMap::new(),
            live_views: Default::default(),
            display_area,
            viewport,
            connected_clients,
            connected_clients_in_app,
            client_display_slots,
            mode_info,
            character_cell_size,
            stacked_resize,
            reserved_top_rows,
            default_mode,
            style,
            session_is_mirrored,
            active_panes: ActivePanes::new(&os_api),
            pane_frame_style,
            panes_to_hide: PanesToHide::default(),
            fullscreen_is_active: None,
            fullscreen_covers_ui,
            senders,
            window_title: None,
            client_id_to_boundaries: HashMap::new(),
            tombstones_before_increase: None,
            tombstones_before_decrease: None,
            acme_rows_before_maximize: None,
            uses_explicit_acme_placement: false,
            dimmed_clients: HashSet::new(),
            panes_with_logged_render_errors: HashSet::new(),
        }
    }
    pub fn set_client_dimmed(&mut self, client_id: ClientId, dimmed: bool) {
        if dimmed {
            self.dimmed_clients.insert(client_id);
        } else {
            self.dimmed_clients.remove(&client_id);
        }
        self.set_force_render();
    }
    pub fn add_pane_with_existing_geom(&mut self, pane_id: PaneId, mut pane: Box<dyn Pane>) {
        if self.panes.is_empty() {
            self.fit_pane_to_native_acme_viewport_if_needed(pane.as_mut());
        }
        if self.pane_frame_style.draws_full_frames() {
            pane.set_content_offset(Offset::frame(1));
        }
        self.panes.insert(pane_id, pane);
    }
    pub fn replace_active_pane(
        &mut self,
        pane: Box<dyn Pane>,
        client_id: ClientId,
    ) -> ReplacePaneResult {
        let Some(active_pane_id) = self.active_panes.get(&client_id).copied() else {
            log::error!("No active pane to replace for client {}", client_id);
            return Err(pane);
        };
        self.replace_pane(active_pane_id, pane)
    }
    pub fn replace_pane(
        &mut self,
        pane_id: PaneId,
        mut with_pane: Box<dyn Pane>,
    ) -> ReplacePaneResult {
        let with_pane_id = with_pane.pid();
        let Some(removed_pane) = self.panes.remove(&pane_id) else {
            log::error!("Cannot replace pane {:?}: pane not found", pane_id);
            return Err(with_pane);
        };
        if self.pane_frame_style.draws_full_frames() && !with_pane.borderless() {
            with_pane.set_content_offset(Offset::frame(1));
        }
        let removed_pane_geom = removed_pane.position_and_size();
        let removed_pane_geom_override = removed_pane.geom_override();
        with_pane.set_geom(removed_pane_geom);
        match removed_pane_geom_override {
            Some(geom_override) => with_pane.set_geom_override(geom_override),
            None => with_pane.reset_size_and_position_override(),
        };
        self.panes.insert(with_pane_id, with_pane);
        // The replacement inherits the removed pane's geom_override (above);
        // if the removed pane was the fullscreen pane, retarget the fullscreen
        // bookkeeping so unset_fullscreen can later reset the override on the
        // pane that actually carries it.
        if self.fullscreen_is_active == Some(pane_id) {
            self.fullscreen_is_active = Some(with_pane_id);
        }
        self.panes_to_hide
            .replace_beneath_fullscreen(&pane_id, with_pane_id);

        self.move_clients_between_panes(pane_id, with_pane_id);
        self.active_panes.retarget_last_pane(pane_id, with_pane_id);
        self.reapply_pane_frames();
        Ok(removed_pane)
    }
    pub fn insert_pane(
        &mut self,
        pane_id: PaneId,
        pane: Box<dyn Pane>,
        client_id: Option<ClientId>,
    ) -> Option<Box<dyn Pane>> {
        let should_relayout = true;
        self.add_pane(pane_id, pane, should_relayout, client_id)
    }
    pub fn set_pane_logical_position(&mut self, pane_id: PaneId, logical_position: usize) {
        if let Some(pane) = self.panes.get_mut(&pane_id) {
            let mut position_and_size = pane.position_and_size();
            position_and_size.logical_position = Some(logical_position);
            pane.set_geom(position_and_size);
        }
    }
    pub fn insert_pane_without_relayout(
        &mut self,
        pane_id: PaneId,
        pane: Box<dyn Pane>,
        client_id: Option<ClientId>,
    ) -> Option<Box<dyn Pane>> {
        let should_relayout = false;
        self.add_pane(pane_id, pane, should_relayout, client_id)
    }
    pub fn has_room_for_new_pane(&mut self) -> bool {
        let cursor_height_width_ratio = self.cursor_height_width_ratio();
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let has_room_for_new_pane = pane_grid
            .find_room_for_new_pane(cursor_height_width_ratio)
            .is_some();
        has_room_for_new_pane || pane_grid.has_room_for_new_stacked_pane() || self.panes.is_empty()
    }
    pub fn room_left_in_stack_of_pane_id(&mut self, pane_id: &PaneId) -> Option<usize> {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        pane_grid.room_left_in_stack_of_pane_id(pane_id)
    }

    pub fn assign_geom_for_pane_with_run(&mut self, run: Option<Run>) {
        // here we're removing the first pane we find with this run instruction and re-adding it so
        // that it gets a new geom similar to how it would when being added to the tab originally
        if let Some(pane_id) = self
            .panes
            .iter()
            .find_map(|(pid, p)| {
                if Run::fills_same_layout_slot(p.invoked_with(), &run) {
                    Some(pid)
                } else {
                    None
                }
            })
            .copied()
        {
            if let Some(mut pane) = self.panes.remove(&pane_id) {
                // we must strip the logical position here because it's likely a straggler from
                // this pane's previous tab and would cause chaos if considered in the new one
                let mut pane_geom = pane.position_and_size();
                pane_geom.logical_position = None;
                pane.set_geom(pane_geom);
                self.add_pane_with_existing_geom(pane.pid(), pane);
            }
        }
    }
    pub fn add_pane_to_stack(
        &mut self,
        pane_id_in_stack: &PaneId,
        mut pane: Box<dyn Pane>,
    ) -> Option<Box<dyn Pane>> {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        match pane_grid.make_room_in_stack_of_pane_id_for_pane(pane_id_in_stack) {
            Ok(new_pane_geom) => {
                pane.set_geom(new_pane_geom);
                self.panes.insert(pane.pid(), pane);
                self.set_force_render();
                None
            },
            Err(_e) => {
                let should_relayout = false;
                self.add_pane_without_stacked_resize(pane.pid(), pane, should_relayout)
            },
        }
    }
    fn add_pane(
        &mut self,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
        should_relayout: bool,
        client_id: Option<ClientId>,
    ) -> Option<Box<dyn Pane>> {
        if self.panes.is_empty() {
            self.fit_pane_to_native_acme_viewport_if_needed(pane.as_mut());
            self.panes.insert(pane_id, pane);
            return None;
        }
        let stacked_resize = { *self.stacked_resize.borrow() };

        if let Some(client_id) = client_id {
            if stacked_resize && self.is_connected(&client_id) {
                return self.add_pane_with_stacked_resize(
                    pane_id,
                    pane,
                    should_relayout,
                    client_id,
                );
            }
        }
        self.add_pane_without_stacked_resize(pane_id, pane, should_relayout)
    }
    fn add_pane_without_stacked_resize(
        &mut self,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
        should_relayout: bool,
    ) -> Option<Box<dyn Pane>> {
        let cursor_height_width_ratio = self.cursor_height_width_ratio();
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let pane_id_and_split_direction =
            pane_grid.find_room_for_new_pane(cursor_height_width_ratio);
        match pane_id_and_split_direction {
            Some((pane_id_to_split, split_direction)) => {
                let Some(pane_to_split) = self.panes.get_mut(&pane_id_to_split) else {
                    log::error!("Pane to split {:?} not found", pane_id_to_split);
                    return Some(pane);
                };
                let size_of_both_panes = pane_to_split.position_and_size();
                match split(split_direction, &size_of_both_panes) {
                    Some((first_geom, second_geom)) => {
                        pane_to_split.set_geom(first_geom);
                        pane.set_geom(second_geom);
                        self.panes.insert(pane_id, pane);
                        if should_relayout {
                            self.relayout(!split_direction);
                        }
                        None
                    },
                    None => {
                        log::error!("Failed to split pane {:?}", pane_id_to_split);
                        Some(pane)
                    },
                }
            },
            None => match pane_grid.make_room_in_stack_for_pane() {
                Ok(new_pane_geom) => {
                    pane.set_geom(new_pane_geom);
                    self.panes.insert(pane_id, pane);
                    self.expand_pane_in_stack(pane_id);
                    None
                },
                Err(e) => {
                    log::error!("Failed to add pane to stack: {:?}", e);
                    Some(pane)
                },
            },
        }
    }
    fn add_pane_with_stacked_resize(
        &mut self,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
        should_relayout: bool,
        client_id: ClientId,
    ) -> Option<Box<dyn Pane>> {
        let cursor_height_width_ratio = self.cursor_height_width_ratio();
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let Some(active_pane_id) = self.active_panes.get(&client_id) else {
            log::error!("Could not find active pane id for client_id");
            return self.add_pane_without_stacked_resize(pane_id, pane, should_relayout);
        };
        if pane_grid
            .get_pane_geom(active_pane_id)
            .map(|p| p.is_stacked())
            .unwrap_or(false)
        {
            // try to add the pane to the stack of the active pane
            match pane_grid.make_room_in_stack_of_pane_id_for_pane(active_pane_id) {
                Ok(new_pane_geom) => {
                    pane.set_geom(new_pane_geom);
                    self.panes.insert(pane_id, pane);

                    self.expand_pane_in_stack(pane_id);
                    return None;
                },
                Err(_e) => {
                    return self.add_pane_without_stacked_resize(pane_id, pane, should_relayout);
                },
            }
        }
        let pane_id_and_split_direction =
            pane_grid.split_pane(active_pane_id, cursor_height_width_ratio);
        match pane_id_and_split_direction {
            Some((pane_id_to_split, split_direction)) => {
                let Some(pane_to_split) = self.panes.get_mut(&pane_id_to_split) else {
                    log::error!("Pane to split {:?} not found", pane_id_to_split);
                    return Some(pane);
                };
                let size_of_both_panes = pane_to_split.position_and_size();
                match split(split_direction, &size_of_both_panes) {
                    Some((first_geom, second_geom)) => {
                        pane_to_split.set_geom(first_geom);
                        pane.set_geom(second_geom);
                        self.panes.insert(pane_id, pane);
                        if should_relayout {
                            self.relayout(!split_direction);
                        }
                        None
                    },
                    None => {
                        log::error!("Failed to split pane {:?}", pane_id_to_split);
                        Some(pane)
                    },
                }
            },
            None => {
                let newly_stacked = pane_grid.make_pane_stacked(active_pane_id).is_ok();
                match pane_grid.make_room_in_stack_of_pane_id_for_pane(active_pane_id) {
                    Ok(new_pane_geom) => {
                        pane.set_geom(new_pane_geom);
                        self.panes.insert(pane_id, pane);
                        None
                    },
                    Err(_e) => {
                        if newly_stacked {
                            pane_grid.unstack_pane(active_pane_id);
                        }
                        self.add_pane_without_stacked_resize(pane_id, pane, should_relayout)
                    },
                }
            },
        }
    }
    pub fn add_pane_to_stack_of_active_pane(
        &mut self,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
        client_id: ClientId,
    ) -> Option<Box<dyn Pane>> {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let Some(active_pane_id) = self.active_panes.get(&client_id) else {
            log::error!("Could not find active pane id for client_id");
            return Some(pane);
        };
        let pane_id_is_stacked = pane_grid
            .get_pane_geom(active_pane_id)
            .map(|p| p.is_stacked())
            .unwrap_or(false);
        let newly_stacked =
            !pane_id_is_stacked && pane_grid.make_pane_stacked(&active_pane_id).is_ok();
        match pane_grid.make_room_in_stack_of_pane_id_for_pane(active_pane_id) {
            Ok(new_pane_geom) => {
                pane.set_geom(new_pane_geom);
                self.panes.insert(pane_id, pane);
                self.set_force_render();
                None
            },
            Err(e) => {
                if newly_stacked {
                    pane_grid.unstack_pane(active_pane_id);
                }
                log::error!("Failed to add pane to stack: {}", e);
                Some(pane)
            },
        }
    }
    pub fn add_pane_to_stack_of_pane_id(
        &mut self,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
        root_pane_id: PaneId,
    ) -> Option<Box<dyn Pane>> {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let pane_id_is_stacked = pane_grid
            .get_pane_geom(&root_pane_id)
            .map(|p| p.is_stacked())
            .unwrap_or(false);
        let mut newly_stacked = false;
        if !pane_id_is_stacked {
            match pane_grid.make_pane_stacked(&root_pane_id) {
                Ok(()) => newly_stacked = true,
                Err(e) => log::error!("Failed to make pane stacked: {:?}", e),
            }
        }
        match pane_grid.make_room_in_stack_of_pane_id_for_pane(&root_pane_id) {
            Ok(new_pane_geom) => {
                pane.set_geom(new_pane_geom);
                self.panes.insert(pane_id, pane);
                self.set_force_render();
                None
            },
            Err(e) => {
                if newly_stacked {
                    pane_grid.unstack_pane(&root_pane_id);
                }
                log::error!("Failed to add pane to stack: {}", e);
                Some(pane)
            },
        }
    }
    pub fn fixed_pane_geoms(&self) -> Vec<Viewport> {
        self.panes
            .values()
            .filter_map(|p| {
                let geom = p.position_and_size();
                if geom.cols.is_fixed() || geom.rows.is_fixed() {
                    Some(geom.into())
                } else {
                    None
                }
            })
            .collect()
    }
    pub fn borderless_pane_geoms(&self) -> Vec<Viewport> {
        self.panes
            .values()
            .filter_map(|p| {
                let geom = p.position_and_size();
                if p.borderless() {
                    Some(geom.into())
                } else {
                    None
                }
            })
            .collect()
    }
    pub fn non_selectable_pane_geoms_inside_viewport(&self) -> Vec<Viewport> {
        self.panes
            .values()
            .filter_map(|p| {
                let geom = p.position_and_size();
                // a borderless plugin pane is part of the ui (eg. the tab-bar or the status-bar)
                // and so is offset out of the viewport just like a non-selectable pane - we cannot
                // rely on selectability alone here, because a plugin only reports it once it has
                // loaded, and until then we'd be calculating (and sending to the pty) wrong sizes
                // for the other panes in this tab
                let is_ui_pane =
                    !p.selectable() || (p.borderless() && matches!(p.pid(), PaneId::Plugin(_)));
                // a collapsed pane holds no space, so it must not shrink the viewport either,
                // or the panes that grew over it would be sized as if it were still there
                if self.panes_to_hide.is_covered(&p.pid()) {
                    return None;
                }
                if is_ui_pane && is_inside_viewport(&self.viewport.borrow(), p) {
                    Some(geom.into())
                } else {
                    None
                }
            })
            .collect()
    }
    pub fn first_selectable_pane_id(&self) -> Option<PaneId> {
        self.panes
            .iter()
            .filter(|(_id, pane)| pane.selectable())
            .map(|(id, _)| id.to_owned())
            .next()
    }
    pub fn pane_ids(&self) -> impl Iterator<Item = &PaneId> {
        self.panes.keys()
    }
    pub fn rendered_pane_ids(&self) -> Vec<PaneId> {
        self.panes
            .iter()
            .filter(|(pane_id, pane)| {
                if self.panes_to_hide.contains(pane_id) {
                    return false;
                }
                let geom = pane.current_geom();
                !(geom.is_stacked() && geom.rows.is_fixed())
            })
            .map(|(pane_id, _pane)| *pane_id)
            .collect()
    }
    pub fn resize_pty_all_panes(&mut self) -> Result<()> {
        for pane in self.panes.values_mut() {
            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size)
                .with_context(|| format!("failed to resize PTY in pane {:?}", pane.pid()))
                .non_fatal();
        }
        Ok(())
    }
    pub fn relayout(&mut self, direction: SplitDirection) {
        let display_area = *self.display_area.borrow();
        let tiled_area =
            native_acme_tiled_area_for_display_area(display_area, self.pane_frame_style);
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            display_area,
            *self.viewport.borrow(),
        );
        match direction {
            SplitDirection::Horizontal => pane_grid.layout(direction, tiled_area.cols.as_usize()),
            SplitDirection::Vertical => pane_grid.layout(direction, tiled_area.rows.as_usize()),
        }
        .or_else(|e| Err(anyError::msg(e)))
        .with_context(|| format!("{:?} relayout of tab failed", direction))
        .non_fatal();

        self.align_panes_to_native_acme_viewport_if_needed();
        self.set_pane_frames(self.pane_frame_style);
    }

    /// Change frame style and resize panes against the resulting viewport once.
    pub fn resize_for_pane_frame_style(
        &mut self,
        new_screen_size: Size,
        pane_frame_style: PaneFrameStyle,
    ) {
        self.pane_frame_style = pane_frame_style;
        if !native_acme_tab_bar_enabled(pane_frame_style) {
            *self.viewport.borrow_mut() = new_screen_size.into();
        }
        self.resize(new_screen_size);
    }

    pub fn reapply_pane_frames(&mut self) {
        // same as set_pane_frames except it reapplies the current situation
        self.set_pane_frames(self.pane_frame_style);
    }
    fn multi_member_stack_ids(&self) -> HashSet<usize> {
        let mut counts = HashMap::new();
        for (id, pane) in &self.panes {
            if !self.panes_to_hide.contains(id) {
                if let Some(stack_id) = pane.current_geom().stacked {
                    *counts.entry(stack_id).or_insert(0) += 1;
                }
            }
        }
        counts
            .into_iter()
            .filter_map(|(id, count)| (count > 1).then_some(id))
            .collect()
    }

    /// Return whether native Acme panes currently cover the reserved viewport.
    #[cfg(test)]
    pub fn native_acme_panes_fill_viewport(&self) -> bool {
        !native_acme_tab_bar_enabled(self.pane_frame_style) || self.acme_columns().is_ok()
    }

    /// Return whether visible native Acme panes have drifted from the reserved viewport.
    pub fn native_acme_panes_need_viewport_repair(&self) -> bool {
        if !native_acme_tab_bar_enabled(self.pane_frame_style)
            || *self.fullscreen_covers_ui.borrow()
        {
            return false;
        }
        if self.acme_columns().is_ok() && !self.native_acme_pane_extents_miss_viewport(true) {
            return false;
        }
        self.native_acme_pane_extents_miss_viewport(false)
            || self.native_acme_pane_extents_miss_viewport(true)
    }

    fn native_acme_pane_extents_miss_viewport(&self, use_current_geom: bool) -> bool {
        let viewport = *self.viewport.borrow();
        let mut min_x = usize::MAX;
        let mut min_y = usize::MAX;
        let mut max_x = 0;
        let mut max_y = 0;
        let mut found_pane = false;

        for (pane_id, pane) in &self.panes {
            if self.panes_to_hide.contains(pane_id) || !pane.selectable() {
                continue;
            }
            let geom = if use_current_geom {
                pane.current_geom()
            } else {
                pane.position_and_size()
            };
            if geom.stacked.is_some() {
                return false;
            }
            found_pane = true;
            min_x = min_x.min(geom.x);
            min_y = min_y.min(geom.y);
            max_x = max_x.max(geom.x + geom.cols.as_usize());
            max_y = max_y.max(geom.y + geom.rows.as_usize());
        }

        found_pane
            && (min_x != viewport.x
                || min_y != viewport.y
                || max_x != viewport.x + viewport.cols
                || max_y != viewport.y + viewport.rows)
    }

    pub fn set_pane_frames(&mut self, pane_frame_style: PaneFrameStyle) {
        self.pane_frame_style = pane_frame_style;
        let draws_full_frames = pane_frame_style.draws_full_frames();
        let draws_titles = pane_frame_style.draws_titles();
        let single_selectable_tiled_pane = self
            .panes
            .values()
            .filter(|p| p.selectable() && !p.borderless())
            .count()
            == 1
            && !native_acme_tab_bar_enabled(pane_frame_style);
        let acme_columns = draws_titles.then(|| self.acme_columns().ok()).flatten();
        let acme_layout_uses_tag_titles = acme_columns.is_some();
        let acme_own_line_title_pane_ids = acme_columns
            .as_ref()
            .map(|columns| acme_own_line_title_pane_ids(columns))
            .unwrap_or_default();
        let acme_panes_before_own_line_title = acme_columns
            .as_ref()
            .map(|columns| acme_panes_before_own_line_title(columns, &acme_own_line_title_pane_ids))
            .unwrap_or_default();
        let viewport = *self.viewport.borrow();
        let no_ui_fullscreen_pane_id = if *self.fullscreen_covers_ui.borrow() {
            self.fullscreen_is_active
        } else {
            None
        };
        let position_and_sizes_of_stacks = {
            StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .positions_and_sizes_of_all_stacks()
                .unwrap_or_else(|| Default::default())
        };
        let multi_member_stack_ids = self.multi_member_stack_ids();
        let reserved_top_rows = if self.fullscreen_is_active.is_some() {
            HashMap::new()
        } else {
            self.reserved_top_rows.borrow().clone()
        };
        for pane in self.panes.values_mut() {
            if no_ui_fullscreen_pane_id == Some(pane.pid()) {
                pane.set_frame(false);
                pane.set_content_offset(Offset::default());
                resize_pty!(pane, self.os_api, self.senders, self.character_cell_size).non_fatal();
                continue;
            }
            if !pane.borderless() {
                pane.set_frame(draws_full_frames);
            }

            let pane_viewport = &viewport;
            let pane_geom = pane.current_geom();
            let native_acme_top_overlap = if native_acme_tab_bar_enabled(self.pane_frame_style)
                && pane_geom.y < viewport.y
                && pane_geom.y + pane_geom.rows.as_usize() > viewport.y
            {
                viewport.y - pane_geom.y
            } else {
                0
            };
            let reserved_rows = reserved_top_rows.get(&pane.pid()).copied().unwrap_or(0);

            #[allow(clippy::if_same_then_else)]
            if reserved_rows > 0 {
                if draws_full_frames && !pane.borderless() {
                    pane.set_content_offset(Offset {
                        top: 1 + reserved_rows,
                        bottom: 1,
                        left: 1,
                        right: 1,
                    });
                } else {
                    let position_and_size = pane.current_geom();
                    let (pane_columns_offset, pane_rows_offset) =
                        pane_content_offset(&position_and_size, pane_viewport);
                    let visible_member_title_rows = if draws_full_frames { 1 } else { 0 };
                    pane.set_content_offset(Offset {
                        top: visible_member_title_rows + reserved_rows,
                        bottom: pane_rows_offset,
                        left: 0,
                        right: pane_columns_offset,
                    });
                }
            } else if draws_full_frames && !pane.borderless() {
                pane.set_content_offset(Offset::frame(1));
            } else if draws_full_frames && pane.borderless() {
                pane.set_content_offset(Offset::default());
            } else if !is_inside_viewport(pane_viewport, pane) && native_acme_top_overlap == 0 {
                pane.set_content_offset(Offset::default());
            } else {
                let mut position_and_size = pane.current_geom();
                let is_stacked = position_and_size.is_stacked();
                let is_flexible = !position_and_size.rows.is_fixed();
                let is_one_liner_in_stack = is_stacked && !is_flexible;
                let pane_is_borderless = pane.borderless();
                if let Some(position_and_size_of_stack) = position_and_size
                    .stacked
                    .and_then(|s_id| position_and_sizes_of_stacks.get(&s_id))
                {
                    position_and_size = *position_and_size_of_stack;
                };
                let (pane_columns_offset, mut pane_rows_offset) =
                    pane_content_offset(&position_and_size, pane_viewport);
                if acme_panes_before_own_line_title.contains(&pane.pid()) {
                    pane_rows_offset = 0;
                }
                let reserve_title_row = if draws_titles {
                    let pane_has_own_line_acme_title =
                        acme_own_line_title_pane_ids.contains(&pane.pid());
                    (pane_has_own_line_acme_title
                        || (!acme_layout_uses_tag_titles
                            && !single_selectable_tiled_pane
                            && !is_one_liner_in_stack))
                        && !pane_is_borderless
                } else {
                    is_stacked
                        && is_flexible
                        && pane
                            .current_geom()
                            .stacked
                            .is_some_and(|id| multi_member_stack_ids.contains(&id))
                };
                if reserve_title_row {
                    pane.set_content_offset(Offset::shift_right_top_and_bottom(
                        pane_columns_offset,
                        1 + native_acme_top_overlap,
                        pane_rows_offset,
                    ));
                } else {
                    pane.set_content_offset(Offset::shift(pane_rows_offset, pane_columns_offset));
                }
            }

            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size).non_fatal();
        }
        self.reset_boundaries();
    }
    fn fit_pane_to_native_acme_viewport_if_needed(&self, pane: &mut dyn Pane) {
        if !native_acme_tab_bar_enabled(self.pane_frame_style) {
            return;
        }
        let viewport = *self.viewport.borrow();
        let current_geom = pane.position_and_size();
        if pane_geom_is_inside_viewport(&viewport, &current_geom) {
            return;
        }
        let mut native_acme_geom = native_acme_tiled_area_for_display_area(
            *self.display_area.borrow(),
            self.pane_frame_style,
        );
        native_acme_geom.logical_position = current_geom.logical_position;
        pane.set_geom(native_acme_geom);
    }

    fn align_panes_to_native_acme_viewport_if_needed(&mut self) {
        // The native Acme tab bar is virtual UI, not a real borderless plugin pane.
        // Some generic tiled layout paths normalize panes to y=0, so shift them
        // back into the reserved viewport before applying title/content offsets.
        if !native_acme_tab_bar_enabled(self.pane_frame_style) {
            return;
        }
        let viewport = *self.viewport.borrow();
        let Some(topmost_pane_y) = self
            .panes
            .iter()
            .filter(|(pane_id, _)| !self.panes_to_hide.contains(pane_id))
            .map(|(_, pane)| pane.current_geom().y)
            .min()
        else {
            return;
        };
        if topmost_pane_y >= viewport.y {
            return;
        }
        let y_offset = viewport.y - topmost_pane_y;
        for pane in self.panes.values_mut() {
            if let Some(mut geom_override) = pane.geom_override() {
                geom_override.y += y_offset;
                pane.set_geom_override(geom_override);
            } else {
                let mut geom = pane.position_and_size();
                geom.y += y_offset;
                pane.set_geom(geom);
            }
        }
    }

    pub fn can_split_pane_horizontally(&mut self, client_id: ClientId) -> bool {
        match self.active_panes.get(&client_id).copied() {
            Some(active_pane_id) => self.can_split_pane_id_horizontally(active_pane_id),
            None => false,
        }
    }
    pub fn can_split_pane_id_horizontally(&mut self, active_pane_id: PaneId) -> bool {
        if let Some(active_pane) = self.panes.get_mut(&active_pane_id) {
            let mut full_pane_size = active_pane.position_and_size();

            if full_pane_size.is_stacked() {
                let Some(position_and_size_of_stack) =
                    StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                        .position_and_size_of_stack(&active_pane_id)
                else {
                    log::error!("Failed to find position and size of stack");
                    return false;
                };
                full_pane_size = position_and_size_of_stack;
            }

            if full_pane_size.rows.as_usize() < MIN_TERMINAL_HEIGHT * 2 {
                return false;
            } else {
                return split(SplitDirection::Horizontal, &full_pane_size).is_some();
            }
        }
        false
    }
    pub fn can_split_pane_vertically(&mut self, client_id: ClientId) -> bool {
        match self.active_panes.get(&client_id).copied() {
            Some(active_pane_id) => self.can_split_pane_id_vertically(active_pane_id),
            None => false,
        }
    }
    pub fn can_split_pane_id_vertically(&mut self, active_pane_id: PaneId) -> bool {
        if let Some(active_pane) = self.panes.get_mut(&active_pane_id) {
            let mut full_pane_size = active_pane.position_and_size();

            if full_pane_size.is_stacked() {
                let Some(position_and_size_of_stack) =
                    StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                        .position_and_size_of_stack(&active_pane_id)
                else {
                    log::error!("Failed to find position and size of stack");
                    return false;
                };
                full_pane_size = position_and_size_of_stack;
            }

            if full_pane_size.cols.as_usize() < MIN_TERMINAL_WIDTH * 2 {
                return false;
            }
            return split(SplitDirection::Vertical, &full_pane_size).is_some();
        }
        false
    }
    pub fn split_pane_horizontally(
        &mut self,
        pid: PaneId,
        new_pane: Box<dyn Pane>,
        client_id: ClientId,
    ) -> Option<Box<dyn Pane>> {
        let Some(active_pane_id) = self.active_panes.get(&client_id).copied() else {
            log::error!("No active pane to split for client {}", client_id);
            return Some(new_pane);
        };
        self.split_pane_id_horizontally(pid, new_pane, active_pane_id)
    }
    pub fn split_pane_id_horizontally(
        &mut self,
        pid: PaneId,
        mut new_pane: Box<dyn Pane>,
        active_pane_id: PaneId,
    ) -> Option<Box<dyn Pane>> {
        let Some(mut full_pane_size) = self
            .panes
            .get(&active_pane_id)
            .map(|p| p.position_and_size())
        else {
            log::error!("Pane to split {:?} not found", active_pane_id);
            return Some(new_pane);
        };
        if full_pane_size.is_stacked() {
            match StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .position_and_size_of_stack(&active_pane_id)
            {
                Some(position_and_size_of_stack) => {
                    full_pane_size = position_and_size_of_stack;
                },
                None => {
                    log::error!("Failed to find position and size of stack");
                },
            }
        }
        let Some(active_pane) = self.panes.get_mut(&active_pane_id) else {
            log::error!("Pane to split {:?} not found", active_pane_id);
            return Some(new_pane);
        };
        if let Some((top_winsize, bottom_winsize)) =
            split(SplitDirection::Horizontal, &full_pane_size)
        {
            if active_pane.position_and_size().is_stacked() {
                match StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                    .resize_panes_in_stack(&active_pane_id, top_winsize)
                {
                    Ok(_) => {},
                    Err(e) => {
                        log::error!("Failed to resize stack: {}", e);
                    },
                }
            } else {
                active_pane.set_geom(top_winsize);
            }
            new_pane.set_geom(bottom_winsize);
            self.panes.insert(pid, new_pane);
            self.relayout(SplitDirection::Vertical);
            None
        } else {
            log::error!("Failed to split pane {:?}", active_pane_id);
            Some(new_pane)
        }
    }
    pub fn split_pane_vertically(
        &mut self,
        pid: PaneId,
        new_pane: Box<dyn Pane>,
        client_id: ClientId,
    ) -> Option<Box<dyn Pane>> {
        let Some(active_pane_id) = self.active_panes.get(&client_id).copied() else {
            log::error!("No active pane to split for client {}", client_id);
            return Some(new_pane);
        };
        self.split_pane_id_vertically(pid, new_pane, active_pane_id)
    }
    pub fn split_pane_id_vertically(
        &mut self,
        pid: PaneId,
        mut new_pane: Box<dyn Pane>,
        active_pane_id: PaneId,
    ) -> Option<Box<dyn Pane>> {
        let Some(mut full_pane_size) = self
            .panes
            .get(&active_pane_id)
            .map(|p| p.position_and_size())
        else {
            log::error!("Pane to split {:?} not found", active_pane_id);
            return Some(new_pane);
        };
        if full_pane_size.is_stacked() {
            match StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .position_and_size_of_stack(&active_pane_id)
            {
                Some(position_and_size_of_stack) => {
                    full_pane_size = position_and_size_of_stack;
                },
                None => {
                    log::error!("Failed to find position and size of stack");
                },
            }
        }
        let Some(active_pane) = self.panes.get_mut(&active_pane_id) else {
            log::error!("Pane to split {:?} not found", active_pane_id);
            return Some(new_pane);
        };
        if let Some((left_winsize, right_winsize)) =
            split(SplitDirection::Vertical, &full_pane_size)
        {
            if active_pane.position_and_size().is_stacked() {
                match StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                    .resize_panes_in_stack(&active_pane_id, left_winsize)
                {
                    Ok(_) => {},
                    Err(e) => {
                        log::error!("Failed to resize stack: {}", e);
                    },
                }
            } else {
                active_pane.set_geom(left_winsize);
            }
            new_pane.set_geom(right_winsize);
            self.panes.insert(pid, new_pane);
            self.relayout(SplitDirection::Horizontal);
            None
        } else {
            log::error!("Failed to split pane {:?}", active_pane_id);
            Some(new_pane)
        }
    }
    pub fn can_insert_acme_column_after(&self, target_pane_id: PaneId) -> bool {
        self.acme_insert_column_error(target_pane_id).is_none()
    }

    pub fn acme_insert_column_error(&self, target_pane_id: PaneId) -> Option<String> {
        let columns = match self.acme_columns() {
            Ok(columns) => columns,
            Err(_) => return Some("NOT AN ACME LAYOUT".into()),
        };
        if !columns
            .iter()
            .any(|column| column.contains_pane(target_pane_id))
        {
            return Some("FOCUS AN ACME PANE".into());
        }
        if !self.can_equalize_column_count(columns.len() + 1) {
            return Some("NOT ENOUGH WIDTH".into());
        }
        None
    }

    pub fn insert_acme_column_after(
        &mut self,
        target_pane_id: PaneId,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
    ) -> Result<()> {
        let columns = self.acme_columns()?;
        let target_column_index = columns
            .iter()
            .position(|column| column.contains_pane(target_pane_id))
            .ok_or_else(|| anyhow!("Focused pane is not in an Acme column"))?;
        if !self.can_equalize_column_count(columns.len() + 1) {
            return Err(anyhow!("Not enough room for another Acme column"));
        }

        let viewport = *self.viewport.borrow();
        pane.set_geom(PaneGeom {
            x: viewport.x,
            y: viewport.y,
            rows: percent_dimension(viewport.rows, viewport.rows),
            cols: percent_dimension(viewport.cols, viewport.cols),
            ..Default::default()
        });
        self.panes.insert(pane_id, pane);

        let mut column_pane_ids: Vec<Vec<PaneId>> =
            columns.iter().map(AcmeColumn::pane_ids).collect();
        column_pane_ids.insert(target_column_index + 1, vec![pane_id]);
        self.apply_equalized_acme_column_widths(&column_pane_ids)?;
        self.uses_explicit_acme_placement = true;
        self.acme_rows_before_maximize = None;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(())
    }

    pub fn can_insert_acme_pane_below(&self, target_pane_id: PaneId) -> bool {
        self.acme_insert_pane_below_error(target_pane_id).is_none()
    }

    /// Checks whether the column has room for an expanded pane below the target.
    pub fn acme_insert_pane_below_error(&self, target_pane_id: PaneId) -> Option<String> {
        let columns = match self.acme_columns() {
            Ok(columns) => columns,
            Err(_) => return Some("NOT AN ACME LAYOUT".into()),
        };
        let Some((column, target_pane_index)) = columns.iter().find_map(|column| {
            column
                .pane_geometries
                .iter()
                .position(|pane_geometry| pane_geometry.pane_id == target_pane_id)
                .map(|pane_index| (column, pane_index))
        }) else {
            return Some("FOCUS AN ACME PANE".into());
        };
        let mut row_heights: Vec<usize> = column
            .pane_geometries
            .iter()
            .map(|pane_geometry| pane_geometry.geom.rows.as_usize())
            .collect();
        row_heights.insert(target_pane_index + 1, MIN_TERMINAL_HEIGHT);
        if !self.can_equalize_acme_pane_rows(&row_heights) {
            return Some("ACME PANE TOO SHORT".into());
        }
        None
    }

    /// Inserts an expanded pane below the target without expanding collapsed siblings.
    pub fn insert_acme_pane_below(
        &mut self,
        target_pane_id: PaneId,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
    ) -> Result<()> {
        let columns = self.acme_columns()?;
        let column = columns
            .iter()
            .find(|column| column.contains_pane(target_pane_id))
            .ok_or_else(|| anyhow!("Focused pane is not in an Acme column"))?;
        let target_pane_index = column
            .pane_geometries
            .iter()
            .position(|pane_geometry| pane_geometry.pane_id == target_pane_id)
            .ok_or_else(|| anyhow!("Focused pane is not in an Acme column"))?;
        let focused_geom = column.pane_geometries[target_pane_index].geom;
        let mut row_heights: Vec<usize> = column
            .pane_geometries
            .iter()
            .map(|pane_geometry| pane_geometry.geom.rows.as_usize())
            .collect();
        row_heights.insert(target_pane_index + 1, MIN_TERMINAL_HEIGHT);
        if !self.can_equalize_acme_pane_rows(&row_heights) {
            return Err(anyhow!("Not enough room for another Acme pane"));
        }

        let mut new_geom = focused_geom;
        // Row equalization must count the new pane as expanded even if its target is collapsed.
        new_geom.rows = percent_dimension(MIN_TERMINAL_HEIGHT, self.viewport.borrow().rows);
        new_geom.logical_position = None;
        pane.set_geom(new_geom);
        self.panes.insert(pane_id, pane);

        let mut column_pane_ids = column.pane_ids();
        column_pane_ids.insert(target_pane_index + 1, pane_id);
        self.apply_equalized_acme_pane_rows(&column_pane_ids, column.x, column.cols)?;
        self.uses_explicit_acme_placement = true;
        self.acme_rows_before_maximize = None;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(())
    }

    /// Use Acme layout operations for title mode or when an Acme placement was requested.
    fn uses_acme_layout(&self) -> bool {
        native_acme_tab_bar_enabled(self.pane_frame_style) || self.uses_explicit_acme_placement
    }

    /// Remove a pane from an Acme-style layout while keeping columns contiguous.
    pub fn remove_acme_pane(&mut self, pane_id: PaneId) -> Result<Option<Box<dyn Pane>>> {
        if !self.uses_acme_layout() {
            return Ok(None);
        }
        let columns = match self.acme_columns() {
            Ok(columns) => columns,
            Err(_) => return Ok(None),
        };
        if !columns.iter().any(|column| column.contains_pane(pane_id)) {
            return Ok(None);
        }
        let focus_target = acme_focus_target_after_removing_pane(&columns, pane_id);

        let viewport = *self.viewport.borrow();
        let planned_geometries = acme_geometries_after_removing_pane(&columns, pane_id, viewport)?;
        self.apply_acme_geometries(planned_geometries)?;

        let closed_pane = self.panes.remove(&pane_id);
        if let Some(focus_target) = focus_target.filter(|pane_id| self.panes.contains_key(pane_id))
        {
            self.move_clients_out_of_pane_to(pane_id, focus_target);
        } else {
            self.move_clients_out_of_pane(pane_id);
        }
        self.acme_rows_before_maximize = None;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(closed_pane)
    }

    fn apply_acme_geometries(&mut self, planned_geometries: Vec<(PaneId, PaneGeom)>) -> Result<()> {
        for (pane_id, geom) in planned_geometries {
            let pane = self
                .panes
                .get_mut(&pane_id)
                .ok_or_else(|| anyhow!("Missing pane in Acme column"))?;
            pane.set_geom(geom);
        }
        Ok(())
    }

    pub fn acme_maximize_pane(&mut self, target_pane_id: PaneId) -> Result<()> {
        let columns = self.acme_columns()?;
        let column = columns
            .iter()
            .find(|column| column.contains_pane(target_pane_id))
            .ok_or_else(|| anyhow!("Focused pane is not in an Acme column"))?;
        if acme_pane_is_maximized(column, target_pane_id) {
            return Ok(());
        }
        let viewport = *self.viewport.borrow();
        let planned_geometries =
            acme_geometries_after_maximizing_pane(&columns, target_pane_id, viewport)?;
        if planned_geometries.is_empty() {
            return Ok(());
        }
        if !self
            .acme_rows_before_maximize
            .as_ref()
            .map(|snapshot| snapshot.matches_column(column))
            .unwrap_or(false)
        {
            self.acme_rows_before_maximize =
                Some(AcmePaneRowsSnapshot::new(column, target_pane_id));
        }
        self.apply_acme_geometries(planned_geometries)?;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(())
    }

    pub fn acme_toggle_title_button_pane(&mut self, target_pane_id: PaneId) -> Result<()> {
        let columns = self.acme_columns()?;
        let column = columns
            .iter()
            .find(|column| column.contains_pane(target_pane_id))
            .ok_or_else(|| anyhow!("Focused pane is not in an Acme column"))?;
        if acme_pane_is_maximized(column, target_pane_id) {
            if self.acme_restore_pane_rows()? {
                return Ok(());
            }
            self.acme_minimize_pane(target_pane_id)
        } else {
            self.acme_maximize_pane(target_pane_id)
        }
    }

    fn acme_restore_pane_rows(&mut self) -> Result<bool> {
        let Some(snapshot) = self.acme_rows_before_maximize.take() else {
            return Ok(false);
        };
        let columns = self.acme_columns()?;
        let viewport = *self.viewport.borrow();
        let planned_geometries =
            acme_geometries_after_restoring_pane_rows(&columns, &snapshot, viewport)?;
        if planned_geometries.is_empty() {
            return Ok(false);
        }
        self.apply_acme_geometries(planned_geometries)?;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(true)
    }

    fn acme_minimize_pane(&mut self, target_pane_id: PaneId) -> Result<()> {
        let columns = self.acme_columns()?;
        let viewport = *self.viewport.borrow();
        let (planned_geometries, focus_target) =
            acme_geometries_after_minimizing_pane(&columns, target_pane_id, viewport)?;
        if planned_geometries.is_empty() {
            return Ok(());
        }
        self.apply_acme_geometries(planned_geometries)?;
        self.acme_rows_before_maximize = None;
        if let Some(focus_target) = focus_target {
            self.move_clients_out_of_pane_to(target_pane_id, focus_target);
        }
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(())
    }

    /// Move an Acme pane into the column under `position`.
    pub fn move_acme_pane_to_position(
        &mut self,
        pane_id: PaneId,
        position: Position,
    ) -> Result<bool> {
        let columns = self.acme_columns()?;
        let viewport = *self.viewport.borrow();
        let planned_geometries = acme_geometries_after_moving_pane_to_position(
            &columns,
            pane_id,
            position.line(),
            position.column(),
            viewport,
            MIN_TERMINAL_HEIGHT,
        )?;
        if planned_geometries.is_empty() {
            return Ok(false);
        }
        self.apply_acme_geometries(planned_geometries)?;
        self.acme_rows_before_maximize = None;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(true)
    }

    /// Extract an Acme pane into a new column after its current column.
    pub fn extract_acme_pane_to_new_column_with_position(
        &mut self,
        pane_id: PaneId,
        release_position: Position,
    ) -> Result<bool> {
        let columns = self.acme_columns()?;
        let viewport = *self.viewport.borrow();
        let planned_geometries = acme_geometries_after_extracting_pane_to_new_column(
            &columns,
            pane_id,
            release_position.column(),
            viewport,
            MIN_TERMINAL_WIDTH,
        )?;
        if planned_geometries.is_empty() {
            return Ok(false);
        }
        self.apply_acme_geometries(planned_geometries)?;
        self.acme_rows_before_maximize = None;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(true)
    }

    /// Reorder an Acme pane within its current column by mouse release position.
    pub fn reorder_acme_pane_with_position(
        &mut self,
        pane_id: PaneId,
        start_position: Position,
        release_position: Position,
    ) -> Result<bool> {
        let columns = self.acme_columns()?;
        let viewport = *self.viewport.borrow();
        let planned_geometries = acme_geometries_after_reordering_pane(
            &columns,
            pane_id,
            start_position.line(),
            release_position.line(),
            release_position.column(),
            viewport,
        )?;
        if planned_geometries.is_empty() {
            return Ok(false);
        }
        self.apply_acme_geometries(planned_geometries)?;
        self.acme_rows_before_maximize = None;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(true)
    }

    /// Move across columns or reorder within the same column from a handle drag.
    pub fn move_or_reorder_acme_pane_with_position(
        &mut self,
        pane_id: PaneId,
        start_position: Position,
        release_position: Position,
    ) -> Result<bool> {
        if self.move_acme_pane_to_position(pane_id, release_position)? {
            return Ok(true);
        }
        if self.extract_acme_pane_to_new_column_with_position(pane_id, release_position)? {
            return Ok(true);
        }
        self.reorder_acme_pane_with_position(pane_id, start_position, release_position)
    }

    /// Swap the column containing `pane_id` with its left or right neighbor.
    pub fn swap_acme_column(&mut self, pane_id: PaneId, direction: Direction) -> Result<bool> {
        let columns = self.acme_columns()?;
        let viewport = *self.viewport.borrow();
        let planned_geometries =
            acme_geometries_after_swapping_column(&columns, pane_id, direction, viewport)?;
        if planned_geometries.is_empty() {
            return Ok(false);
        }
        self.apply_acme_geometries(planned_geometries)?;
        self.acme_rows_before_maximize = None;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(true)
    }

    pub fn equalize_acme_pane_rows(&mut self, target_pane_id: PaneId) -> Result<()> {
        let columns = self.acme_columns()?;
        let column = columns
            .iter()
            .find(|column| column.contains_pane(target_pane_id))
            .ok_or_else(|| anyhow!("Focused pane is not in an Acme column"))?;
        self.apply_equalized_acme_pane_rows(&column.pane_ids(), column.x, column.cols)?;
        self.acme_rows_before_maximize = None;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(())
    }

    pub fn equalize_acme_columns(&mut self) -> Result<()> {
        let columns = self.acme_columns()?;
        let column_pane_ids: Vec<Vec<PaneId>> = columns.iter().map(AcmeColumn::pane_ids).collect();
        self.apply_equalized_acme_column_widths(&column_pane_ids)?;
        self.acme_rows_before_maximize = None;
        self.reapply_pane_frames();
        self.set_force_render();
        Ok(())
    }

    pub fn focus_pane_for_all_clients(&mut self, pane_id: PaneId) {
        let connected_clients: Vec<ClientId> =
            self.connected_clients.borrow().iter().copied().collect();
        for client_id in connected_clients {
            if self
                .panes
                .get(&pane_id)
                .map(|p| p.current_geom().is_stacked())
                .unwrap_or(false)
            {
                let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                    .expand_pane(&pane_id);
            }
            self.focus_pane(pane_id, client_id);
        }
        self.set_force_render();
        self.reapply_pane_frames();
    }
    pub fn pane_ids_in_stack_of_pane_id(&mut self, pane_id: &PaneId) -> Vec<PaneId> {
        if let Some(stack_id) = self
            .panes
            .get(pane_id)
            .and_then(|p| p.position_and_size().stacked)
        {
            StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .pane_ids_in_stack(stack_id)
        } else {
            vec![]
        }
    }
    pub fn focus_pane_for_all_clients_in_stack(&mut self, pane_id: PaneId, stack_id: usize) {
        let connected_clients: Vec<ClientId> =
            self.connected_clients.borrow().iter().copied().collect();
        let pane_ids_in_stack = {
            StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .pane_ids_in_stack(stack_id)
        };
        if self
            .panes
            .get(&pane_id)
            .map(|p| p.current_geom().is_stacked())
            .unwrap_or(false)
        {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&pane_id);
        }
        for client_id in connected_clients {
            if self
                .active_panes
                .get(&client_id)
                .map(|p_id| pane_ids_in_stack.contains(p_id))
                .unwrap_or(false)
            {
                self.active_panes
                    .insert(client_id, pane_id, &mut self.panes);
                self.set_pane_active_at(pane_id);
            }
        }
        self.set_force_render();
        self.reapply_pane_frames();
    }
    pub fn reapply_pane_focus(&mut self) {
        let connected_clients: Vec<ClientId> =
            self.connected_clients.borrow().iter().copied().collect();
        let mut stack_ids_to_pane_ids_to_expand = vec![];
        for client_id in connected_clients {
            match &self.active_panes.get(&client_id).copied() {
                Some(pane_id) => {
                    if let Some(stack_id) = self
                        .panes
                        .get(&pane_id)
                        .and_then(|p| p.current_geom().stacked)
                    {
                        stack_ids_to_pane_ids_to_expand.push((stack_id, *pane_id));
                    }
                    self.active_panes
                        .insert(client_id, *pane_id, &mut self.panes);
                    self.set_pane_active_at(*pane_id);
                },
                None => {
                    if let Some(first_pane_id) = self.first_selectable_pane_id() {
                        let pane_id = first_pane_id;
                        if let Some(stack_id) = self
                            .panes
                            .get(&pane_id)
                            .and_then(|p| p.current_geom().stacked)
                        {
                            stack_ids_to_pane_ids_to_expand.push((stack_id, pane_id));
                        }
                        self.active_panes
                            .insert(client_id, pane_id, &mut self.panes);
                        self.set_pane_active_at(pane_id);
                    }
                },
            }
        }
        for (stack_id, pane_id) in stack_ids_to_pane_ids_to_expand {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&pane_id);
            self.focus_pane_for_all_clients_in_stack(pane_id, stack_id);
        }
        self.set_force_render();
        self.reapply_pane_frames();
    }
    pub fn expand_pane_in_stack(&mut self, pane_id: PaneId) -> Vec<PaneId> {
        // returns all pane ids in stack
        match StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
            .expand_pane(&pane_id)
        {
            Ok(all_panes_in_stack) => {
                let connected_clients: Vec<ClientId> =
                    self.connected_clients.borrow().iter().copied().collect();
                for client_id in connected_clients {
                    if let Some(focused_pane_id_for_client) =
                        self.active_panes.get(&client_id).copied()
                    {
                        if all_panes_in_stack.contains(&focused_pane_id_for_client) {
                            if focused_pane_id_for_client != pane_id {
                                self.active_panes
                                    .set_last_pane(client_id, focused_pane_id_for_client);
                            }
                            self.active_panes
                                .insert(client_id, pane_id, &mut self.panes);
                            self.set_pane_active_at(pane_id);
                        }
                    }
                }
                self.set_force_render();
                self.reapply_pane_frames();
                all_panes_in_stack
            },
            Err(e) => {
                log::error!("Failed to expand pane in stack: {:?}", e);
                vec![]
            },
        }
    }
    pub fn focus_pane(&mut self, pane_id: PaneId, client_id: ClientId) {
        let pane_is_selectable = self
            .panes
            .get(&pane_id)
            .map(|p| p.selectable())
            .unwrap_or(false);
        if !pane_is_selectable {
            log::error!("Cannot focus pane {:?} as it is not selectable!", pane_id);
            return;
        }
        if self.panes_to_hide.is_covered(&pane_id) && self.fullscreen_is_active != Some(pane_id) {
            log::error!("Cannot focus pane {:?} as it is collapsed!", pane_id);
            return;
        }
        if let Some(focused_pane) = self.active_panes.get(&client_id).copied() {
            if pane_id != focused_pane {
                self.active_panes.set_last_pane(client_id, focused_pane);
            }
        }
        if self.panes_to_hide.contains(&pane_id) {
            // this means there is a fullscreen pane that is not the current pane, let's unset it
            // before changing focus
            self.unset_fullscreen();
        }
        if let Some(stack_id) = self
            .panes
            .get(&pane_id)
            .and_then(|p| p.current_geom().stacked)
        {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&pane_id);
            self.focus_pane_for_all_clients_in_stack(pane_id, stack_id);
            self.reapply_pane_frames();
        }
        self.active_panes
            .insert(client_id, pane_id, &mut self.panes);
        if self.session_is_mirrored {
            // move all clients
            let connected_clients: Vec<ClientId> =
                self.connected_clients.borrow().iter().copied().collect();
            for client_id in connected_clients {
                self.active_panes
                    .insert(client_id, pane_id, &mut self.panes);
            }
        }
        self.reset_boundaries();
    }
    pub fn focus_pane_if_exists(&mut self, pane_id: PaneId, client_id: ClientId) -> Result<()> {
        if self.panes.get(&pane_id).is_some() {
            self.focus_pane(pane_id, client_id);
            Ok(())
        } else {
            Err(anyhow!("Pane not found"))
        }
    }
    pub fn focus_pane_at_position(&mut self, position_and_size: PaneGeom, client_id: ClientId) {
        if let Some(pane_id) = self
            .panes
            .iter()
            .find(|(_pid, pane)| pane.position_and_size() == position_and_size)
            .map(|(pid, _p)| *pid)
        {
            if let Some(currently_active_pane_id) = self.active_panes.get(&client_id) {
                let prev_geom = {
                    if let Some(currently_focused_pane) =
                        self.panes.get_mut(currently_active_pane_id)
                    {
                        let prev_geom = currently_focused_pane.position_and_size();
                        currently_focused_pane.set_geom(position_and_size);
                        Some(prev_geom)
                    } else {
                        None
                    }
                };
                if let Some(prev_geom) = prev_geom {
                    if let Some(previous_pane) = self.panes.get_mut(&pane_id) {
                        previous_pane.set_geom(prev_geom);
                        self.reset_boundaries();
                    }
                }
            }
        }
    }
    pub fn focus_pane_if_client_not_focused(&mut self, pane_id: PaneId, client_id: ClientId) {
        match self.active_panes.get(&client_id) {
            Some(already_focused_pane_id) => self.focus_pane(*already_focused_pane_id, client_id),
            None => self.focus_pane(pane_id, client_id),
        }
    }
    pub fn clear_active_panes(&mut self) {
        self.active_panes.clear(&mut self.panes);
        self.reset_boundaries();
    }
    pub fn first_active_pane_id(&self) -> Option<PaneId> {
        self.connected_clients
            .borrow()
            .iter()
            .next()
            .and_then(|first_client_id| self.active_panes.get(first_client_id).copied())
    }
    pub fn focused_pane_id(&self, client_id: ClientId) -> Option<PaneId> {
        self.active_panes.get(&client_id).copied()
    }
    #[allow(clippy::borrowed_box)]
    pub fn get_pane(&self, pane_id: PaneId) -> Option<&Box<dyn Pane>> {
        self.panes.get(&pane_id)
    }
    pub fn get_pane_mut(&mut self, pane_id: PaneId) -> Option<&mut Box<dyn Pane>> {
        self.panes.get_mut(&pane_id)
    }
    pub fn get_active_pane_id(&self, client_id: ClientId) -> Option<PaneId> {
        self.active_panes.get(&client_id).copied()
    }
    pub fn get_last_pane_id(&self, client_id: ClientId) -> Option<PaneId> {
        self.active_panes.get_last(&client_id).copied()
    }
    pub fn panes_contain(&self, pane_id: &PaneId) -> bool {
        self.panes.contains_key(pane_id)
    }
    pub fn set_force_render(&mut self) {
        for pane in self.panes.values_mut() {
            pane.set_should_render(true);
            pane.set_should_render_boundaries(true);
            pane.render_full_viewport();
        }
        self.reset_boundaries();
    }
    pub fn has_active_panes(&self) -> bool {
        !self.active_panes.is_empty()
    }
    pub fn has_panes(&self) -> bool {
        !self.panes.is_empty()
    }
    pub fn render(
        &mut self,
        output: &mut Output,
        floating_panes_are_visible: bool,
        mouse_hover_pane_id: &HashMap<ClientId, PaneId>,
        current_pane_group: HashMap<ClientId, Vec<PaneId>>,
        client_id_override: Option<ClientId>,
        help_text_visible: &HashMap<ClientId, bool>,
        mouse_scroll_resize: bool,
        mouse_hover_tips: bool,
    ) -> Result<()> {
        let err_context = || "failed to render tiled panes";

        let mut connected_clients: HashSet<ClientId> =
            { self.connected_clients.borrow().iter().copied().collect() };

        // If we have a client_id_override (for watcher rendering), add it temporarily
        if let Some(override_id) = client_id_override {
            connected_clients.insert(override_id);
        }

        let connected_clients: Vec<ClientId> = connected_clients.into_iter().collect();
        let multiple_users_exist_in_session = { self.connected_clients_in_app.borrow().len() > 1 };
        let mut client_id_to_boundaries: HashMap<ClientId, Boundaries> = HashMap::new();
        let fallback_line_style = self
            .style
            .border_style
            .uniform_style()
            .unwrap_or(LineStyle::Single);
        let under_floating = if floating_panes_are_visible {
            zellij_utils::structured_render::PANE_UNDER_FLOATING
        } else {
            0
        };
        let active_panes = if floating_panes_are_visible {
            HashMap::new()
        } else {
            self.active_panes
                .iter()
                .filter(|(client_id, _pane_id)| connected_clients.contains(client_id))
                .map(|(client_id, pane_id)| (*client_id, *pane_id))
                .collect()
        };
        let acme_columns = self
            .pane_frame_style
            .draws_titles()
            .then(|| self.acme_columns().ok())
            .flatten();
        let acme_layout_uses_tag_titles = acme_columns.is_some();
        let acme_title_pane_ids = acme_columns
            .as_ref()
            .map(|columns| acme_title_pane_ids(columns))
            .unwrap_or_default();
        let acme_previous_line_title_pane_ids = acme_columns
            .as_ref()
            .map(|columns| acme_previous_line_title_pane_ids(columns))
            .unwrap_or_default();
        let acme_own_line_title_boundary_segments = acme_columns
            .as_ref()
            .map(|columns| acme_own_line_title_boundary_segments(columns))
            .unwrap_or_default();
        let (stacked_pane_ids_under_flexible_pane, stacked_pane_ids_over_flexible_pane) = {
            StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .stacked_pane_ids_under_and_over_flexible_panes()
                .with_context(err_context)?
        };
        let (stacked_pane_ids_on_top_of_stacks, stacked_pane_ids_on_bottom_of_stacks) = {
            StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .stacked_pane_ids_on_top_and_bottom_of_stacks()
                .with_context(err_context)?
        };
        let multi_member_stack_ids = self.multi_member_stack_ids();
        let selectable_pane_count = self.panes.iter().filter(|(_, p)| p.selectable()).count();
        let content_pane_count = self
            .panes
            .iter()
            .filter(|(_, p)| p.selectable() && !p.borderless())
            .count();
        let omit_pane_title = self.pane_frame_style.draws_titles()
            && content_pane_count == 1
            && !native_acme_tab_bar_enabled(self.pane_frame_style);
        macro_rules! log_render_error {
            ($logged:expr, $failed:ident, $pane_id:expr, $err_context:expr, $result:expr) => {
                if let Err(e) = $result {
                    if !$logged.contains(&$pane_id) && !$failed.contains(&$pane_id) {
                        Err::<(), _>(e).with_context($err_context).non_fatal();
                    }
                    $failed.insert($pane_id);
                }
            };
        }
        let mut panes_that_failed_to_render: HashSet<PaneId> = HashSet::new();
        for (kind, pane) in self.panes.iter_mut() {
            match kind {
                PaneId::Terminal(_) => {
                    output.add_pane_contents(
                        &connected_clients,
                        pane.pid(),
                        pane.pane_contents(None, false, None),
                    );
                    if output.collect_ansi_pane_contents {
                        output.add_pane_contents_with_ansi(
                            &connected_clients,
                            pane.pid(),
                            pane.pane_contents_with_ansi(None, false, None),
                        );
                    }
                },
                PaneId::Plugin(_) => {
                    for client_id in &connected_clients {
                        output.add_pane_contents(
                            &[*client_id],
                            pane.pid(),
                            pane.pane_contents(Some(*client_id), false, None),
                        );
                        if output.collect_ansi_pane_contents {
                            output.add_pane_contents_with_ansi(
                                &[*client_id],
                                pane.pid(),
                                pane.pane_contents_with_ansi(Some(*client_id), false, None),
                            );
                        }
                    }
                },
            }

            if !self.panes_to_hide.contains(&pane.pid()) {
                let pane_is_stacked_under =
                    stacked_pane_ids_under_flexible_pane.contains(&pane.pid());
                let pane_is_stacked_over =
                    stacked_pane_ids_over_flexible_pane.contains(&pane.pid());
                let pane_is_on_top_of_stack =
                    stacked_pane_ids_on_top_of_stacks.contains(&pane.pid());
                let pane_is_on_bottom_of_stack =
                    stacked_pane_ids_on_bottom_of_stacks.contains(&pane.pid());
                let pane_is_no_ui_fullscreen = *self.fullscreen_covers_ui.borrow()
                    && self.fullscreen_is_active == Some(pane.pid());
                let should_draw_pane_frames =
                    self.pane_frame_style.draws_full_frames() && !pane_is_no_ui_fullscreen;
                let pane_is_stacked = pane
                    .current_geom()
                    .stacked
                    .is_some_and(|id| multi_member_stack_ids.contains(&id));
                let pane_is_one_liner_in_stack =
                    pane_is_stacked && pane.current_geom().rows.is_fixed();
                let pane_is_selectable = pane.selectable();
                for client_id in &connected_clients {
                    let focused = active_panes.get(client_id) == Some(&pane.pid());
                    output.add_pane_rect(
                        *client_id,
                        pane_rect_for_pane(pane, should_draw_pane_frames, focused, under_floating),
                        crate::output::PaneScroll::of(pane.pid(), pane.viewport_scroll_state()),
                    );
                }
                let show_help_text = active_panes.iter().any(|(client_id, pane_id)| {
                    pane_id == &pane.pid()
                        && help_text_visible.get(client_id).copied().unwrap_or(false)
                }) && selectable_pane_count > 1
                    && self.fullscreen_is_active.is_none();
                let reserved_rows_for_pane = if self.fullscreen_is_active.is_some() {
                    0
                } else {
                    { self.reserved_top_rows.borrow().get(&pane.pid()).copied() }.unwrap_or(0)
                };
                let viewport = *self.viewport.borrow();
                let pane_geom = pane.current_geom();
                let native_acme_top_overlap = if native_acme_tab_bar_enabled(self.pane_frame_style)
                    && pane_geom.y < viewport.y
                    && pane_geom.y + pane_geom.rows.as_usize() > viewport.y
                {
                    viewport.y - pane_geom.y
                } else {
                    0
                };
                let visible_member_frame_override = if reserved_rows_for_pane > 0 {
                    let mut geom = pane.current_geom();
                    geom.y += reserved_rows_for_pane;
                    geom.rows.decrease_inner(reserved_rows_for_pane);
                    Some(geom)
                } else if native_acme_top_overlap > 0 {
                    let mut geom = pane.current_geom();
                    geom.y += native_acme_top_overlap;
                    geom.rows.decrease_inner(native_acme_top_overlap);
                    Some(geom)
                } else {
                    None
                };
                let pane_has_guest_modal = pane.has_guest_modal_for_any_client();
                let pane_has_acme_title = acme_title_pane_ids.contains(&pane.pid())
                    || (native_acme_tab_bar_enabled(self.pane_frame_style)
                        && pane_is_selectable
                        && !pane.borderless());
                let omit_title = if acme_layout_uses_tag_titles {
                    !pane_has_acme_title
                } else {
                    omit_pane_title && reserved_rows_for_pane == 0
                };
                let mut pane_contents_and_ui = PaneContentsAndUi::new(
                    pane,
                    output,
                    self.style,
                    &active_panes,
                    multiple_users_exist_in_session,
                    None,
                    PaneFrameRenderOptions {
                        pane_is_stacked_under,
                        pane_is_stacked_over,
                        should_draw_pane_frames,
                        frameless_title_fills_width: self.pane_frame_style.draws_titles(),
                        frameless_title_on_previous_line: acme_previous_line_title_pane_ids
                            .contains(&pane.pid()),
                        acme_title: pane_has_acme_title,
                        show_help_text,
                        omit_title,
                        mouse_scroll_resize,
                        mouse_hover_tips,
                    },
                    &mouse_hover_pane_id,
                    current_pane_group.clone(),
                    self.dimmed_clients.clone(),
                    &self.client_display_slots.borrow(),
                );
                pane_contents_and_ui.set_frame_geom_override(visible_member_frame_override);
                pane_contents_and_ui.set_stacked_render_override(pane_is_stacked);
                if client_id_override.is_none() {
                    pane_contents_and_ui.set_live_views(self.live_views.clone());
                }
                pane_contents_and_ui.set_blank_title(reserved_rows_for_pane > 0);
                for client_id in &connected_clients {
                    let (client_mode, client_base_mode) = self
                        .mode_info
                        .borrow()
                        .get(client_id)
                        .map(|info| (info.mode, info.base_mode.unwrap_or(self.default_mode)))
                        .unwrap_or((self.default_mode, self.default_mode));
                    let err_context =
                        || format!("failed to render tiled panes for client {client_id}");
                    if let PaneId::Plugin(..) = kind {
                        if !pane_is_one_liner_in_stack {
                            log_render_error!(
                                self.panes_with_logged_render_errors,
                                panes_that_failed_to_render,
                                *kind,
                                err_context,
                                pane_contents_and_ui.render_pane_contents_for_client(*client_id)
                            );
                        }
                    }
                    let is_floating = false;
                    if pane_is_no_ui_fullscreen {
                    } else if self.pane_frame_style.draws_full_frames() {
                        log_render_error!(
                            self.panes_with_logged_render_errors,
                            panes_that_failed_to_render,
                            *kind,
                            err_context,
                            pane_contents_and_ui.render_pane_frame(
                                *client_id,
                                client_mode,
                                client_base_mode,
                                self.session_is_mirrored,
                                is_floating,
                                pane_is_selectable,
                            )
                        );
                    } else if (self.pane_frame_style.draws_titles() || pane_is_stacked)
                        && reserved_rows_for_pane == 0
                    {
                        log_render_error!(
                            self.panes_with_logged_render_errors,
                            panes_that_failed_to_render,
                            *kind,
                            err_context,
                            pane_contents_and_ui.render_pane_frame(
                                *client_id,
                                client_mode,
                                client_base_mode,
                                self.session_is_mirrored,
                                is_floating,
                                pane_is_selectable,
                            )
                        );
                        let boundaries =
                            client_id_to_boundaries
                                .entry(*client_id)
                                .or_insert_with(|| {
                                    Boundaries::new(*self.viewport.borrow(), fallback_line_style)
                                });
                        pane_contents_and_ui.render_pane_boundaries(
                            *client_id,
                            client_mode,
                            boundaries,
                            self.session_is_mirrored,
                            pane_is_on_top_of_stack,
                            pane_is_on_bottom_of_stack,
                        );
                    } else {
                        let boundaries =
                            client_id_to_boundaries
                                .entry(*client_id)
                                .or_insert_with(|| {
                                    Boundaries::new(*self.viewport.borrow(), fallback_line_style)
                                });
                        pane_contents_and_ui.render_pane_boundaries(
                            *client_id,
                            client_mode,
                            boundaries,
                            self.session_is_mirrored,
                            pane_is_on_top_of_stack,
                            pane_is_on_bottom_of_stack,
                        );
                    }
                    pane_contents_and_ui.render_terminal_title_if_needed(
                        *client_id,
                        client_mode,
                        &mut self.window_title,
                    );
                }
                if let PaneId::Terminal(..) = kind {
                    if !pane_is_one_liner_in_stack {
                        if pane_has_guest_modal {
                            let (modal_clients, plain_clients): (Vec<ClientId>, Vec<ClientId>) =
                                connected_clients.iter().copied().partition(|client_id| {
                                    pane_contents_and_ui.client_has_guest_modal(*client_id)
                                });
                            if !plain_clients.is_empty() {
                                log_render_error!(
                                    self.panes_with_logged_render_errors,
                                    panes_that_failed_to_render,
                                    *kind,
                                    err_context,
                                    pane_contents_and_ui.render_pane_contents_to_multiple_clients(
                                        plain_clients.iter().copied(),
                                    )
                                );
                            } else {
                                pane_contents_and_ui.drain_pane_render_state();
                            }
                            for client_id in modal_clients {
                                log_render_error!(
                                    self.panes_with_logged_render_errors,
                                    panes_that_failed_to_render,
                                    *kind,
                                    err_context,
                                    pane_contents_and_ui.render_guest_modal_for_client(client_id)
                                );
                            }
                        } else {
                            log_render_error!(
                                self.panes_with_logged_render_errors,
                                panes_that_failed_to_render,
                                *kind,
                                err_context,
                                pane_contents_and_ui.render_pane_contents_to_multiple_clients(
                                    connected_clients.iter().copied(),
                                )
                            );
                        }
                    }
                }
                for client_id in &connected_clients {
                    log_render_error!(
                        self.panes_with_logged_render_errors,
                        panes_that_failed_to_render,
                        *kind,
                        err_context,
                        pane_contents_and_ui.render_fake_cursor_if_needed(*client_id)
                    );
                }
            }
        }
        self.panes_with_logged_render_errors = panes_that_failed_to_render;
        // render boundaries if needed
        for (client_id, mut boundaries) in client_id_to_boundaries {
            if acme_layout_uses_tag_titles {
                boundaries.set_color(ACME_BOUNDARY_COLOR);
            }
            boundaries.remove_horizontal_segments(&acme_own_line_title_boundary_segments);
            if acme_layout_uses_tag_titles {
                boundaries.use_heavy_verticals();
            }
            let mut boundaries_to_render = match boundaries
                .render(self.client_id_to_boundaries.get(&client_id))
                .with_context(err_context)
            {
                Ok(boundaries_to_render) => boundaries_to_render,
                Err(e) => {
                    Err::<(), _>(e).non_fatal();
                    continue;
                },
            };
            self.client_id_to_boundaries.insert(client_id, boundaries);
            if self.dimmed_clients.contains(&client_id) {
                crate::ui::pane_contents_and_ui::dim_character_chunks(&mut boundaries_to_render);
            }
            output
                .add_character_chunks_to_client(client_id, boundaries_to_render, None)
                .with_context(err_context)
                .non_fatal();
        }
        if !acme_title_pane_ids.is_empty() {
            for (pane_id, pane) in self.panes.iter_mut() {
                if !acme_title_pane_ids.contains(pane_id) || self.panes_to_hide.contains(pane_id) {
                    continue;
                }
                let pane_is_selectable = pane.selectable();
                let mut pane_contents_and_ui = PaneContentsAndUi::new(
                    pane,
                    output,
                    self.style,
                    &active_panes,
                    multiple_users_exist_in_session,
                    None,
                    PaneFrameRenderOptions {
                        frameless_title_fills_width: true,
                        frameless_title_on_previous_line: acme_previous_line_title_pane_ids
                            .contains(pane_id),
                        acme_title: true,
                        mouse_scroll_resize,
                        mouse_hover_tips,
                        ..Default::default()
                    },
                    mouse_hover_pane_id,
                    current_pane_group.clone(),
                    self.dimmed_clients.clone(),
                    &self.client_display_slots.borrow(),
                );
                pane_contents_and_ui.force_render_frame();
                for client_id in &connected_clients {
                    let (client_mode, client_base_mode) = self
                        .mode_info
                        .borrow()
                        .get(client_id)
                        .map(|info| (info.mode, info.base_mode.unwrap_or(self.default_mode)))
                        .unwrap_or((InputMode::default(), self.default_mode));
                    pane_contents_and_ui
                        .render_pane_frame(
                            *client_id,
                            client_mode,
                            client_base_mode,
                            self.session_is_mirrored,
                            false,
                            pane_is_selectable,
                        )
                        .with_context(err_context)?;
                }
            }
        }
        if !floating_panes_are_visible
            && acme_layout_uses_tag_titles
            && self.panes.iter().any(|(pane_id, pane)| {
                acme_title_pane_ids.contains(pane_id)
                    && !self.panes_to_hide.contains(pane_id)
                    && pane.busy_since().is_some()
            })
        {
            let _ = self
                .senders
                .send_to_background_jobs(BackgroundJob::AnimateLongRunningCommandTitles);
        }
        if floating_panes_are_visible {
            // we do this here so that when they are toggled off, we will make sure to re-render the title
            self.window_title = None;
        }
        Ok(())
    }
    pub fn get_panes(&self) -> impl Iterator<Item = (&PaneId, &Box<dyn Pane>)> {
        self.panes.iter()
    }
    pub fn position_and_size_of_stack(&mut self, pane_id: &PaneId) -> Option<PaneGeom> {
        StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
            .position_and_size_of_stack(pane_id)
    }
    pub fn set_geom_for_pane_with_run(
        &mut self,
        run: Option<Run>,
        geom: PaneGeom,
        should_be_borderless: Option<bool>,
        border_style: Option<BorderStyleOverride>,
    ) {
        match self
            .panes
            .iter_mut()
            .find(|(_, p)| Run::fills_same_layout_slot(p.invoked_with(), &run))
        {
            Some((_, pane)) => {
                pane.set_geom(geom);
                if let Some(border_style) = border_style {
                    pane.set_border_style_override(border_style);
                }

                if let Some(should_be_borderless) = should_be_borderless {
                    pane.set_borderless(should_be_borderless);
                    if should_be_borderless {
                        pane.set_content_offset(Offset::default());
                    } else {
                        pane.set_content_offset(Offset::frame(1));
                    }
                } else if self.pane_frame_style.draws_full_frames() {
                    pane.set_content_offset(Offset::frame(1));
                }
            },
            None => {
                log::error!("Failed to find pane with run: {:?}", run);
            },
        }
    }
    pub fn set_geom_for_pane_with_id(&mut self, pane_id: &PaneId, geom: PaneGeom) {
        match self.panes.get_mut(pane_id) {
            Some(pane) => {
                pane.set_geom(geom);
            },
            None => {
                log::error!("Failed to find pane with id: {:?}", pane_id);
            },
        }
    }
    fn display_area_changed(&self, new_screen_size: Size) -> bool {
        let display_area = self.display_area.borrow();
        new_screen_size.rows != display_area.rows || new_screen_size.cols != display_area.cols
    }
    pub fn force_resize(&mut self) {
        let display_area = self.display_area.borrow().clone();
        self.resize(display_area);
    }

    /// Resize tiled panes without letting native Acme column widths diverge across rows.
    pub fn resize(&mut self, new_screen_size: Size) {
        {
            if self.display_area_changed(new_screen_size) {
                self.clear_tombstones();
            }
            let mut display_area = self.display_area.borrow_mut();
            let mut viewport = self.viewport.borrow_mut();
            let Size { rows, cols } = new_screen_size;
            let target_viewport =
                native_acme_viewport_for_display_area(new_screen_size, self.pane_frame_style);
            let mut pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *display_area,
                *viewport,
            );

            let preserve_acme_columns = native_acme_tab_bar_enabled(self.pane_frame_style);
            let resize_horizontally = |pane_grid: &mut TiledPaneGrid,
                                       display_area: &mut Size,
                                       viewport: &mut Viewport,
                                       cols: usize|
             -> bool {
                // Independent pane widths can diverge across rows when rounded layout
                // percentages leave spare space (eg. restored 33% + 66% columns).
                let result = if preserve_acme_columns {
                    pane_grid.layout_acme_columns(cols)
                } else {
                    pane_grid.layout(SplitDirection::Horizontal, cols)
                };
                match result {
                    Ok(_) => {
                        let column_difference = cols as isize - display_area.cols as isize;
                        viewport.cols = (viewport.cols as isize + column_difference) as usize;
                        display_area.cols = cols;
                        true
                    },
                    Err(e) => match e.downcast_ref::<ZellijError>() {
                        Some(ZellijError::PaneSizeUnchanged) => true,
                        _ => false,
                    },
                }
            };

            let resize_vertically = |pane_grid: &mut TiledPaneGrid,
                                     display_area: &mut Size,
                                     viewport: &mut Viewport,
                                     rows: usize|
             -> bool {
                let target_rows = if preserve_acme_columns { target_viewport.rows } else { rows };
                match pane_grid.layout(SplitDirection::Vertical, target_rows) {
                    Ok(_) => {
                        let row_difference = rows as isize - display_area.rows as isize;
                        viewport.rows = (viewport.rows as isize + row_difference) as usize;
                        display_area.rows = rows;
                        true
                    },
                    Err(e) => match e.downcast_ref::<ZellijError>() {
                        Some(ZellijError::PaneSizeUnchanged) => true,
                        _ => false,
                    },
                }
            };

            let successfully_resized_horizontally =
                resize_horizontally(&mut pane_grid, &mut display_area, &mut viewport, cols);
            if successfully_resized_horizontally {
                resize_vertically(&mut pane_grid, &mut display_area, &mut viewport, rows);
            } else {
                log::warn!("Failed to resize horizontally, attempting to first resize vertically");
                let successfully_resized_vertically =
                    resize_vertically(&mut pane_grid, &mut display_area, &mut viewport, rows);
                if successfully_resized_vertically {
                    resize_horizontally(&mut pane_grid, &mut display_area, &mut viewport, cols);
                } else {
                    log::error!("Failed to resize vertically, will not attempt again.");
                }
            }
            if preserve_acme_columns {
                *viewport = target_viewport;
            }
            display_area.rows = rows;
            display_area.cols = cols;
        }
        self.align_panes_to_native_acme_viewport_if_needed();
        self.set_pane_frames(self.pane_frame_style);
    }

    pub fn resize_active_pane(
        &mut self,
        client_id: ClientId,
        strategy: &ResizeStrategy,
    ) -> Result<()> {
        if *self.stacked_resize.borrow() && strategy.direction.is_none() {
            if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
                self.stacked_resize_pane_with_id(active_pane_id, strategy, None)?;
                self.reapply_pane_frames();
            }
        } else {
            if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
                self.resize_pane_with_id(*strategy, active_pane_id, None)?;
            }
        }

        Ok(())
    }
    fn resize_or_stack_pane_up(&mut self, pane_id: PaneId, resize_percent: (f64, f64)) -> bool {
        // true - successfully resized
        let mut strategy = ResizeStrategy::new(Resize::Increase, Some(Direction::Up));
        strategy.invert_on_boundaries = false;
        let successfully_resized_up =
            match self.resize_pane_with_id(strategy, pane_id, Some(resize_percent)) {
                Ok(_) => true,
                Err(_) => false,
            };
        if successfully_resized_up {
            return true;
        } else {
            let mut pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            if let Some(pane_ids_to_resize) = pane_grid.stack_pane_up(&pane_id) {
                for pane_id in pane_ids_to_resize {
                    if let Some(pane) = self.panes.get_mut(&pane_id) {
                        let _ =
                            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size);
                    }
                }
                return true;
            }
        }
        false
    }
    fn resize_or_stack_pane_down(&mut self, pane_id: PaneId, resize_percent: (f64, f64)) -> bool {
        // true - successfully resized
        let mut strategy = ResizeStrategy::new(Resize::Increase, Some(Direction::Down));
        strategy.invert_on_boundaries = false;
        let successfully_resized_up =
            match self.resize_pane_with_id(strategy, pane_id, Some(resize_percent)) {
                Ok(_) => true,
                Err(_) => false,
            };
        if successfully_resized_up {
            return true;
        } else {
            let mut pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            if let Some(pane_ids_to_resize) = pane_grid.stack_pane_down(&pane_id) {
                for pane_id in pane_ids_to_resize {
                    if let Some(pane) = self.panes.get_mut(&pane_id) {
                        let _ =
                            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size);
                    }
                }
                return true;
            }
        }
        false
    }
    fn resize_or_stack_pane_left(&mut self, pane_id: PaneId, resize_percent: (f64, f64)) -> bool {
        // true - successfully resized
        let mut strategy = ResizeStrategy::new(Resize::Increase, Some(Direction::Left));
        strategy.invert_on_boundaries = false;
        let successfully_resized_up =
            match self.resize_pane_with_id(strategy, pane_id, Some(resize_percent)) {
                Ok(_) => true,
                Err(_) => false,
            };
        if successfully_resized_up {
            return true;
        } else {
            let mut pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            if let Some(pane_ids_to_resize) = pane_grid.stack_pane_left(&pane_id) {
                for pane_id in pane_ids_to_resize {
                    if let Some(pane) = self.panes.get_mut(&pane_id) {
                        let _ =
                            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size);
                    }
                }
                return true;
            }
        }
        false
    }
    fn resize_or_stack_pane_right(&mut self, pane_id: PaneId, resize_percent: (f64, f64)) -> bool {
        // true - successfully resized
        let mut strategy = ResizeStrategy::new(Resize::Increase, Some(Direction::Right));
        strategy.invert_on_boundaries = false;
        let successfully_resized_up =
            match self.resize_pane_with_id(strategy, pane_id, Some(resize_percent)) {
                Ok(_) => true,
                Err(_) => false,
            };
        if successfully_resized_up {
            return true;
        } else {
            let mut pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            if let Some(pane_ids_to_resize) = pane_grid.stack_pane_right(&pane_id) {
                for pane_id in pane_ids_to_resize {
                    if let Some(pane) = self.panes.get_mut(&pane_id) {
                        let _ =
                            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size);
                    }
                }
                return true;
            }
        }
        false
    }
    fn update_tombstones_before_increase(
        &mut self,
        focused_pane_id: PaneId,
        pane_state: HashMap<PaneId, PaneGeom>,
    ) {
        match self.tombstones_before_increase.as_mut() {
            Some((focused_pane_id_in_tombstone, pane_geoms)) => {
                let last_state = pane_geoms.last();
                let last_state_has_same_pane_count = last_state
                    .map(|last_state| last_state.len() == pane_state.len())
                    .unwrap_or(false);
                let last_state_equals_current_state = last_state
                    .map(|last_state| last_state == &pane_state)
                    .unwrap_or(false);
                if last_state_equals_current_state {
                    return;
                }
                if *focused_pane_id_in_tombstone == focused_pane_id
                    && last_state_has_same_pane_count
                {
                    pane_geoms.push(pane_state);
                } else {
                    self.clear_tombstones();
                    self.tombstones_before_increase = Some((focused_pane_id, vec![pane_state]));
                }
            },
            None => {
                self.clear_tombstones();
                self.tombstones_before_increase = Some((focused_pane_id, vec![pane_state]));
            },
        }
    }
    fn update_tombstones_before_decrease(
        &mut self,
        focused_pane_id: PaneId,
        pane_state: HashMap<PaneId, PaneGeom>,
    ) {
        match self.tombstones_before_decrease.as_mut() {
            Some((focused_pane_id_in_tombstone, pane_geoms)) => {
                let last_state = pane_geoms.last();
                let last_state_has_same_pane_count = last_state
                    .map(|last_state| last_state.len() == pane_state.len())
                    .unwrap_or(false);
                let last_state_equals_current_state = last_state
                    .map(|last_state| last_state == &pane_state)
                    .unwrap_or(false);
                if last_state_equals_current_state {
                    return;
                }
                if *focused_pane_id_in_tombstone == focused_pane_id
                    && last_state_has_same_pane_count
                {
                    pane_geoms.push(pane_state);
                } else {
                    self.clear_tombstones();
                    self.tombstones_before_decrease = Some((focused_pane_id, vec![pane_state]));
                }
            },
            None => {
                self.clear_tombstones();
                self.tombstones_before_decrease = Some((focused_pane_id, vec![pane_state]));
            },
        }
    }
    fn clear_tombstones(&mut self) {
        self.tombstones_before_increase = None;
        self.tombstones_before_decrease = None;
    }
    pub fn stacked_resize_pane_with_id(
        &mut self,
        pane_id: PaneId,
        strategy: &ResizeStrategy,
        // override as rarely as possible to maintain ux consistency
        resize_percent_override: Option<(f64, f64)>,
    ) -> Result<bool> {
        let resize_percent = resize_percent_override.unwrap_or((30.0, 30.0));
        match strategy.resize {
            Resize::Increase => {
                match self.tombstones_before_decrease.as_mut() {
                    Some((tombstone_pane_id, tombstone_pane_state))
                        if *tombstone_pane_id == pane_id =>
                    {
                        if let Some(last_state) = tombstone_pane_state.pop() {
                            if last_state.len() == self.panes.len() {
                                for (pane_id, pane_geom) in last_state {
                                    self.panes
                                        .get_mut(&pane_id)
                                        .map(|pane| pane.set_geom(pane_geom));
                                }
                                self.reapply_pane_frames();
                                return Ok(true);
                            } else {
                                self.tombstones_before_decrease = None;
                            }
                        }
                    },
                    _ => {},
                }

                let mut current_pane_state = HashMap::new();
                for (pane_id, pane) in &self.panes {
                    current_pane_state.insert(*pane_id, pane.current_geom());
                }

                let (
                    direct_neighboring_pane_ids_above,
                    direct_neighboring_pane_ids_below,
                    direct_neighboring_pane_ids_to_the_left,
                    direct_neighboring_pane_ids_to_the_right,
                ) = {
                    let pane_grid = TiledPaneGrid::new(
                        &mut self.panes,
                        &self.panes_to_hide,
                        *self.display_area.borrow(),
                        *self.viewport.borrow(),
                    );
                    (
                        pane_grid.direct_neighboring_pane_ids_above(&pane_id),
                        pane_grid.direct_neighboring_pane_ids_below(&pane_id),
                        pane_grid.direct_neighboring_pane_ids_to_the_left(&pane_id),
                        pane_grid.direct_neighboring_pane_ids_to_the_right(&pane_id),
                    )
                };
                if !direct_neighboring_pane_ids_above.is_empty() {
                    if self.resize_or_stack_pane_up(pane_id, resize_percent) {
                        self.update_tombstones_before_increase(pane_id, current_pane_state);
                        return Ok(true);
                    }
                }
                if !direct_neighboring_pane_ids_below.is_empty() {
                    if self.resize_or_stack_pane_down(pane_id, resize_percent) {
                        self.update_tombstones_before_increase(pane_id, current_pane_state);
                        return Ok(true);
                    }
                }
                if !direct_neighboring_pane_ids_to_the_left.is_empty() {
                    if self.resize_or_stack_pane_left(pane_id, resize_percent) {
                        self.update_tombstones_before_increase(pane_id, current_pane_state);
                        return Ok(true);
                    }
                }
                if !direct_neighboring_pane_ids_to_the_right.is_empty() {
                    if self.resize_or_stack_pane_right(pane_id, resize_percent) {
                        self.update_tombstones_before_increase(pane_id, current_pane_state);
                        return Ok(true);
                    }
                }
                // normal resize if we can't do anything...
                match self.resize_pane_with_id(*strategy, pane_id, None) {
                    Ok(size_changed) => {
                        if size_changed {
                            self.update_tombstones_before_increase(pane_id, current_pane_state);
                        } else {
                            if self.fullscreen_is_active.is_none() {
                                self.toggle_pane_fullscreen(pane_id);
                                return Ok(self.fullscreen_is_active.is_some());
                            } else {
                                return Ok(false);
                            }
                        }
                        return Ok(size_changed);
                    },
                    Err(e) => Err(e),
                }
            },
            Resize::Decrease => {
                if self.fullscreen_is_active.is_some() {
                    self.unset_fullscreen();
                    return Ok(true);
                }

                match self.tombstones_before_increase.as_mut() {
                    Some((tombstone_pane_id, tombstone_pane_state))
                        if *tombstone_pane_id == pane_id =>
                    {
                        if let Some(last_state) = tombstone_pane_state.pop() {
                            if last_state.len() == self.panes.len() {
                                for (pane_id, pane_geom) in last_state {
                                    self.panes
                                        .get_mut(&pane_id)
                                        .map(|pane| pane.set_geom(pane_geom));
                                }
                                self.reapply_pane_frames();
                                return Ok(true);
                            } else {
                                self.tombstones_before_increase = None;
                            }
                        }
                    },
                    _ => {},
                }

                let mut current_pane_state = HashMap::new();
                for (pane_id, pane) in &self.panes {
                    current_pane_state.insert(*pane_id, pane.current_geom());
                }

                let mut pane_grid = TiledPaneGrid::new(
                    &mut self.panes,
                    &self.panes_to_hide,
                    *self.display_area.borrow(),
                    *self.viewport.borrow(),
                );
                if let Some(pane_ids_to_resize) = pane_grid.unstack_pane_up(&pane_id) {
                    for pane_id in pane_ids_to_resize {
                        if let Some(pane) = self.panes.get_mut(&pane_id) {
                            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size)
                                .non_fatal();
                        }
                    }
                    self.reapply_pane_frames();
                    self.update_tombstones_before_decrease(pane_id, current_pane_state);
                    Ok(true)
                } else {
                    // normal resize if we were not inside a stack
                    // first try with our custom resize_percent
                    match self.resize_pane_with_id(*strategy, pane_id, Some(resize_percent)) {
                        Ok(pane_size_changed) => {
                            if pane_size_changed {
                                self.update_tombstones_before_decrease(pane_id, current_pane_state);
                                self.reapply_pane_frames();
                                Ok(pane_size_changed)
                            } else {
                                // if it doesn't work, try with the default resize percent
                                match self.resize_pane_with_id(*strategy, pane_id, None) {
                                    Ok(pane_size_changed) => {
                                        if pane_size_changed {
                                            self.update_tombstones_before_decrease(
                                                pane_id,
                                                current_pane_state,
                                            );
                                            self.reapply_pane_frames();
                                        }
                                        Ok(pane_size_changed)
                                    },
                                    Err(e) => Err(e),
                                }
                            }
                        },
                        Err(e) => Err(e),
                    }
                }
            },
        }
    }
    pub fn resize_pane_with_id(
        &mut self,
        strategy: ResizeStrategy,
        pane_id: PaneId,
        resize_percent: Option<(f64, f64)>,
    ) -> Result<bool> {
        let err_context = || format!("failed to resize pand with id: {:?}", pane_id);
        let change_by = resize_percent.unwrap_or((RESIZE_PERCENT, RESIZE_PERCENT));

        if let Some(changed) =
            self.resize_acme_pane_with_strategies(pane_id, &[strategy], change_by)?
        {
            return Ok(changed);
        }

        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );

        let mut pane_size_changed = false;
        match pane_grid
            .change_pane_size(&pane_id, &strategy, change_by)
            .with_context(err_context)
        {
            Ok(changed) => {
                pane_size_changed = changed;
            },
            Err(err) => match err.downcast_ref::<ZellijError>() {
                Some(ZellijError::PaneSizeUnchanged) => {
                    // try once more with double the resize percent, but let's keep it at that
                    match pane_grid
                        .change_pane_size(
                            &pane_id,
                            &strategy,
                            (RESIZE_PERCENT * 2.0, RESIZE_PERCENT * 2.0),
                        )
                        .with_context(err_context)
                    {
                        Ok(_) => {},
                        Err(err) => match err.downcast_ref::<ZellijError>() {
                            Some(ZellijError::PaneSizeUnchanged) => Err::<(), _>(err).non_fatal(),
                            _ => {
                                return Err(err);
                            },
                        },
                    }
                },
                _ => {
                    return Err(err);
                },
            },
        }

        for pane in self.panes.values_mut() {
            // TODO: only for the panes whose width/height actually changed
            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size).non_fatal();
        }
        self.reset_boundaries();
        Ok(pane_size_changed)
    }

    pub fn pane_edge_can_move(&mut self, pane_id: PaneId, direction: Direction) -> bool {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        pane_grid.edge_can_move(&pane_id, direction)
    }


    /// Snapshot the initial Acme column rows for a mouse resize drag.
    pub fn acme_resize_snapshot(&self, pane_id: PaneId) -> Option<Vec<(PaneId, PaneGeom)>> {
        if !self.uses_acme_layout() {
            return None;
        }
        let columns = self.acme_columns().ok()?;
        let column = columns
            .iter()
            .find(|column| column.contains_pane(pane_id))?;
        Some(
            column
                .pane_geometries
                .iter()
                .map(|pane_geometry| (pane_geometry.pane_id, pane_geometry.geom))
                .collect(),
        )
    }

    /// Resize an Acme pane from the drag-start row snapshot to avoid cumulative drift.
    pub fn resize_acme_pane_with_snapshot(
        &mut self,
        pane_id: PaneId,
        snapshot: &[(PaneId, PaneGeom)],
        strategies: &[ResizeStrategy],
        row_delta: usize,
    ) -> Result<bool> {
        let vertical_strategies: Vec<&ResizeStrategy> = strategies
            .iter()
            .filter(|strategy| matches!(strategy.direction, Some(Direction::Up | Direction::Down)))
            .collect();
        if vertical_strategies.is_empty() && row_delta > 0 {
            return Ok(false);
        }
        let Some(pane_index) = snapshot
            .iter()
            .position(|(snapshot_pane_id, _geom)| *snapshot_pane_id == pane_id)
        else {
            return Ok(false);
        };
        let Some((_, first_geom)) = snapshot.first() else {
            return Ok(false);
        };
        let viewport = *self.viewport.borrow();
        let mut column = AcmeColumn {
            x: first_geom.x,
            cols: first_geom.cols.as_usize(),
            pane_geometries: snapshot
                .iter()
                .map(|(pane_id, geom)| AcmePaneGeometry {
                    pane_id: *pane_id,
                    geom: *geom,
                })
                .collect(),
        };
        if row_delta > 0 {
            for strategy in vertical_strategies {
                resize_acme_column_pane(&mut column, pane_index, strategy, row_delta, viewport)?;
            }
        }

        let mut changed = false;
        for pane_geometry in column.pane_geometries {
            let pane = self
                .panes
                .get_mut(&pane_geometry.pane_id)
                .ok_or_else(|| anyhow!("Missing pane in Acme column"))?;
            if pane.position_and_size() != pane_geometry.geom {
                changed = true;
                pane.set_geom(pane_geometry.geom);
            }
        }
        if changed {
            self.acme_rows_before_maximize = None;
            self.reapply_pane_frames();
            self.set_force_render();
        }
        Ok(changed)
    }

    /// Resize an Acme pane while preserving full-height column geometry.
    fn resize_acme_pane_with_strategies(
        &mut self,
        pane_id: PaneId,
        strategies: &[ResizeStrategy],
        change_by: (f64, f64),
    ) -> Result<Option<bool>> {
        if !self.uses_acme_layout() {
            return Ok(None);
        }
        let acme_strategies: Vec<&ResizeStrategy> = strategies
            .iter()
            .filter(|strategy| {
                matches!(
                    strategy.direction,
                    Some(Direction::Up | Direction::Down | Direction::Left | Direction::Right)
                )
            })
            .collect();
        if acme_strategies.is_empty() {
            return Ok(None);
        }

        let viewport = *self.viewport.borrow();
        let row_delta = resize_percent_to_cells(change_by.1, viewport.rows);
        let col_delta = resize_percent_to_cells(change_by.0, viewport.cols);
        let mut columns = match self.acme_columns() {
            Ok(columns) => columns,
            Err(_) => return Ok(None),
        };
        let Some(column_index) = columns
            .iter()
            .position(|column| column.contains_pane(pane_id))
        else {
            return Ok(None);
        };
        let pane_index = columns[column_index]
            .pane_geometries
            .iter()
            .position(|pane_geometry| pane_geometry.pane_id == pane_id)
            .ok_or_else(|| anyhow!("Pane is not in an Acme column"))?;

        let mut changed = false;
        for strategy in acme_strategies {
            match strategy.direction {
                Some(Direction::Up | Direction::Down) if row_delta > 0 => {
                    changed |= resize_acme_column_pane(
                        &mut columns[column_index],
                        pane_index,
                        strategy,
                        row_delta,
                        viewport,
                    )?;
                },
                Some(Direction::Left | Direction::Right) if col_delta > 0 => {
                    changed |= resize_acme_column_width(
                        &mut columns,
                        column_index,
                        strategy,
                        col_delta,
                        viewport,
                    )?;
                },
                _ => {},
            }
        }
        if changed {
            for pane_geometry in columns.iter().flat_map(|column| &column.pane_geometries) {
                let pane = self
                    .panes
                    .get_mut(&pane_geometry.pane_id)
                    .ok_or_else(|| anyhow!("Missing pane in Acme column"))?;
                pane.set_geom(pane_geometry.geom);
            }
            self.acme_rows_before_maximize = None;
            self.reapply_pane_frames();
            self.set_force_render();
        }
        Ok(Some(changed))
    }

    pub fn resize_pane_with_strategies(
        &mut self,
        pane_id: PaneId,
        strategies: &[ResizeStrategy],
        change_by: (f64, f64),
    ) -> Result<()> {
        let err_context = || format!("failed to resize pane {:?} with strategies", pane_id);

        if self
            .resize_acme_pane_with_strategies(pane_id, strategies, change_by)?
            .is_some()
        {
            return Ok(());
        }

        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );

        for strategy in strategies {
            let _ = pane_grid
                .change_pane_size(&pane_id, strategy, change_by)
                .with_context(err_context);
        }

        for pane in self.panes.values_mut() {
            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size).non_fatal();
        }
        self.reset_boundaries();
        Ok(())
    }

    pub fn focus_next_pane(&mut self, client_id: ClientId) {
        let Some(active_pane_id) = self.get_active_pane_id(client_id) else {
            return;
        };
        let next_active_pane_id = {
            let pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            pane_grid.next_selectable_pane_id(&active_pane_id)
        };
        let Some(next_active_pane_id) = next_active_pane_id else {
            return;
        };
        if self
            .panes
            .get(&next_active_pane_id)
            .map(|p| p.current_geom().is_stacked())
            .unwrap_or(false)
        {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&next_active_pane_id);
            self.reapply_pane_frames();
        }

        if active_pane_id != next_active_pane_id {
            self.active_panes.set_last_pane(client_id, active_pane_id);
        }
        self.active_panes
            .insert(client_id, next_active_pane_id, &mut self.panes);
        self.set_pane_active_at(next_active_pane_id);
        self.reset_boundaries();
    }
    pub fn focus_previous_pane(&mut self, client_id: ClientId) {
        let Some(active_pane_id) = self.get_active_pane_id(client_id) else {
            return;
        };
        let next_active_pane_id = {
            let pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            pane_grid.previous_selectable_pane_id(&active_pane_id)
        };
        let Some(next_active_pane_id) = next_active_pane_id else {
            return;
        };

        if self
            .panes
            .get(&next_active_pane_id)
            .map(|p| p.current_geom().is_stacked())
            .unwrap_or(false)
        {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&next_active_pane_id);
            self.reapply_pane_frames();
        }
        if active_pane_id != next_active_pane_id {
            self.active_panes.set_last_pane(client_id, active_pane_id);
        }
        self.active_panes
            .insert(client_id, next_active_pane_id, &mut self.panes);
        self.set_pane_active_at(next_active_pane_id);
        self.reset_boundaries();
    }
    pub fn focus_last_pane(&mut self, client_id: ClientId) {
        let Some(last_pane_id) = self.get_last_pane_id(client_id) else {
            self.focus_previous_pane(client_id);
            return;
        };

        let Some(previously_active_pane_id) = self.active_panes.get(&client_id).copied() else {
            return;
        };
        if !self.panes.contains_key(&last_pane_id) || last_pane_id == previously_active_pane_id {
            self.focus_previous_pane(client_id);
            return;
        }

        if let Some(previously_active_pane) = self.panes.get_mut(&previously_active_pane_id) {
            previously_active_pane.set_should_render(true);
            previously_active_pane.render_full_viewport();
        }

        let Some(next_active_pane) = self.panes.get_mut(&last_pane_id) else {
            return;
        };
        let stacked = next_active_pane.current_geom().stacked;
        next_active_pane.set_should_render(true);
        // we render the full viewport to remove any ui elements that might have been
        // there before (eg. another user's cursor)
        next_active_pane.render_full_viewport();

        self.focus_pane(last_pane_id, client_id);
        self.set_pane_active_at(last_pane_id);
        if let Some(stack_id) = stacked {
            // we do this because a stack pane focus change also changes its
            // geometry and we need to let the pty know about this (like in a
            // normal size change)
            self.focus_pane_for_all_clients_in_stack(last_pane_id, stack_id);
            self.reapply_pane_frames();
        }
    }
    fn set_pane_active_at(&mut self, pane_id: PaneId) {
        if let Some(pane) = self.get_pane_mut(pane_id) {
            pane.set_active_at(Instant::now());
        }
    }
    pub fn cursor_height_width_ratio(&self) -> Option<usize> {
        let character_cell_size = self.character_cell_size.borrow();
        character_cell_size.map(|size_in_pixels| {
            (size_in_pixels.height as f64 / size_in_pixels.width as f64).round() as usize
        })
    }
    pub fn focus_pane_on_edge(&mut self, direction: Direction, client_id: ClientId) {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let Some(next_index) = pane_grid.pane_id_on_edge(direction) else {
            return;
        };
        if let Some(previously_active_pane) = self
            .active_panes
            .get(&client_id)
            .copied()
            .and_then(|active_pane_id| self.panes.get_mut(&active_pane_id))
        {
            previously_active_pane.set_should_render(true);
            previously_active_pane.render_full_viewport();
        }
        if let Some(next_active_pane) = self.panes.get_mut(&next_index) {
            next_active_pane.set_should_render(true);
            next_active_pane.render_full_viewport();
        }

        self.focus_pane(next_index, client_id);
        self.set_pane_active_at(next_index);
    }
    pub fn focus_pane_adjacent_to(
        &mut self,
        pane_id: PaneId,
        direction: Direction,
        client_id: ClientId,
    ) -> Option<PaneId> {
        if !self.panes.contains_key(&pane_id) {
            return None;
        }
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let next_index = match direction {
            Direction::Left => pane_grid.next_selectable_pane_id_to_the_left(&pane_id),
            Direction::Down => pane_grid.next_selectable_pane_id_below(&pane_id, false),
            Direction::Up => pane_grid.next_selectable_pane_id_above(&pane_id, false),
            Direction::Right => pane_grid.next_selectable_pane_id_to_the_right(&pane_id),
        }?;
        if let Some(previously_active_pane) = self
            .active_panes
            .get(&client_id)
            .copied()
            .and_then(|active_pane_id| self.panes.get_mut(&active_pane_id))
        {
            previously_active_pane.set_should_render(true);
            previously_active_pane.render_full_viewport();
        }
        if let Some(next_active_pane) = self.panes.get_mut(&next_index) {
            next_active_pane.set_should_render(true);
            next_active_pane.render_full_viewport();
        }
        self.focus_pane(next_index, client_id);
        self.set_pane_active_at(next_index);
        Some(next_index)
    }
    pub fn move_focus_left(&mut self, client_id: ClientId) -> bool {
        match self.get_active_pane_id(client_id) {
            Some(active_pane_id) => {
                let pane_grid = TiledPaneGrid::new(
                    &mut self.panes,
                    &self.panes_to_hide,
                    *self.display_area.borrow(),
                    *self.viewport.borrow(),
                );
                let next_index = pane_grid.next_selectable_pane_id_to_the_left(&active_pane_id);
                match next_index {
                    Some(p) => {
                        if let Some(previously_active_pane) = self.panes.get_mut(&active_pane_id) {
                            previously_active_pane.set_should_render(true);
                            previously_active_pane.render_full_viewport();
                        }

                        if let Some(next_active_pane) = self.panes.get_mut(&p) {
                            next_active_pane.set_should_render(true);
                            next_active_pane.render_full_viewport();
                        }

                        self.focus_pane(p, client_id);
                        self.set_pane_active_at(p);

                        true
                    },
                    None => false,
                }
            },
            None => false,
        }
    }
    pub fn move_focus_down(&mut self, client_id: ClientId) -> bool {
        match self.get_active_pane_id(client_id) {
            Some(active_pane_id) => {
                let mut pane_grid = TiledPaneGrid::new(
                    &mut self.panes,
                    &self.panes_to_hide,
                    *self.display_area.borrow(),
                    *self.viewport.borrow(),
                );
                let next_index = pane_grid
                    .next_selectable_pane_id_below(&active_pane_id, false)
                    .or_else(|| pane_grid.progress_stack_down_if_in_stack(&active_pane_id));
                match next_index {
                    Some(p) => {
                        if let Some(previously_active_pane) = self.panes.get_mut(&active_pane_id) {
                            previously_active_pane.set_should_render(true);
                            previously_active_pane.render_full_viewport();
                        }

                        let mut next_active_pane_stack_id = None;
                        if let Some(next_active_pane) = self.panes.get_mut(&p) {
                            next_active_pane_stack_id = next_active_pane.current_geom().stacked;
                            next_active_pane.set_should_render(true);
                            next_active_pane.render_full_viewport();
                        }

                        self.focus_pane(p, client_id);
                        self.set_pane_active_at(p);
                        if let Some(stack_id) = next_active_pane_stack_id {
                            // we do this because a stack pane focus change also changes its
                            // geometry and we need to let the pty know about this (like in a
                            // normal size change)
                            self.focus_pane_for_all_clients_in_stack(p, stack_id);
                            self.reapply_pane_frames();
                        }

                        true
                    },
                    None => false,
                }
            },
            None => false,
        }
    }
    pub fn move_focus_up(&mut self, client_id: ClientId) -> bool {
        match self.get_active_pane_id(client_id) {
            Some(active_pane_id) => {
                let mut pane_grid = TiledPaneGrid::new(
                    &mut self.panes,
                    &self.panes_to_hide,
                    *self.display_area.borrow(),
                    *self.viewport.borrow(),
                );
                let next_index = pane_grid
                    .next_selectable_pane_id_above(&active_pane_id, false)
                    .or_else(|| pane_grid.progress_stack_up_if_in_stack(&active_pane_id));
                match next_index {
                    Some(p) => {
                        if let Some(previously_active_pane) = self.panes.get_mut(&active_pane_id) {
                            previously_active_pane.set_should_render(true);
                            previously_active_pane.render_full_viewport();
                        }

                        let mut next_active_pane_stack_id = None;
                        if let Some(next_active_pane) = self.panes.get_mut(&p) {
                            next_active_pane_stack_id = next_active_pane.current_geom().stacked;
                            next_active_pane.set_should_render(true);
                            next_active_pane.render_full_viewport();
                        }

                        self.focus_pane(p, client_id);
                        self.set_pane_active_at(p);
                        if let Some(stack_id) = next_active_pane_stack_id {
                            // we do this because a stack pane focus change also changes its
                            // geometry and we need to let the pty know about this (like in a
                            // normal size change)
                            self.focus_pane_for_all_clients_in_stack(p, stack_id);
                            self.reapply_pane_frames();
                        }

                        true
                    },
                    None => false,
                }
            },
            None => false,
        }
    }
    pub fn move_focus_right(&mut self, client_id: ClientId) -> bool {
        match self.get_active_pane_id(client_id) {
            Some(active_pane_id) => {
                let pane_grid = TiledPaneGrid::new(
                    &mut self.panes,
                    &self.panes_to_hide,
                    *self.display_area.borrow(),
                    *self.viewport.borrow(),
                );
                let next_index = pane_grid.next_selectable_pane_id_to_the_right(&active_pane_id);
                match next_index {
                    Some(p) => {
                        if let Some(previously_active_pane) = self.panes.get_mut(&active_pane_id) {
                            previously_active_pane.set_should_render(true);
                            previously_active_pane.render_full_viewport();
                        }

                        if let Some(next_active_pane) = self.panes.get_mut(&p) {
                            next_active_pane.set_should_render(true);
                            next_active_pane.render_full_viewport();
                        }

                        self.focus_pane(p, client_id);
                        self.set_pane_active_at(p);

                        true
                    },
                    None => false,
                }
            },
            None => false,
        }
    }
    pub fn switch_active_pane_with(&mut self, pane_id: PaneId) {
        if let Some(active_pane_id) = self.first_active_pane_id() {
            if let PaneId::Plugin(_) = active_pane_id {
                // we do not implicitly change the location of plugin panes
                // TODO: we might want to make this configurable through a layout property or a
                // plugin API
                return;
            }
            let Some(current_position) = self.panes.get(&active_pane_id) else {
                return;
            };
            let prev_geom = current_position.position_and_size();
            let prev_geom_override = current_position.geom_override();

            let Some(new_position) = self.panes.get_mut(&pane_id) else {
                return;
            };
            let next_geom = new_position.position_and_size();
            let next_geom_override = new_position.geom_override();
            new_position.set_geom(prev_geom);
            if let Some(geom) = prev_geom_override {
                new_position.set_geom_override(geom);
            }
            resize_pty!(
                new_position,
                self.os_api,
                self.senders,
                self.character_cell_size
            )
            .non_fatal();
            new_position.set_should_render(true);

            if let Some(current_position) = self.panes.get_mut(&active_pane_id) {
                current_position.set_geom(next_geom);
                if let Some(geom) = next_geom_override {
                    current_position.set_geom_override(geom);
                }
                resize_pty!(
                    current_position,
                    self.os_api,
                    self.senders,
                    self.character_cell_size
                )
                .non_fatal();
                current_position.set_should_render(true);
            }
            self.focus_pane_for_all_clients(active_pane_id);
            self.set_pane_frames(self.pane_frame_style);
        }
    }
    pub fn move_active_pane(&mut self, search_backwards: bool, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.move_pane(search_backwards, active_pane_id)
        }
    }
    pub fn move_pane(&mut self, search_backwards: bool, pane_id: PaneId) {
        let new_position_id = {
            let pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            if search_backwards {
                pane_grid.previous_selectable_pane_id(&pane_id)
            } else {
                pane_grid.next_selectable_pane_id(&pane_id)
            }
        };
        let Some(new_position_id) = new_position_id else {
            return;
        };
        if !self.panes.contains_key(&new_position_id) {
            return;
        }
        if self
            .panes
            .get(&new_position_id)
            .map(|p| p.current_geom().is_stacked())
            .unwrap_or(false)
        {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&new_position_id);
            self.reapply_pane_frames();
        }

        self.swap_pane_positions(pane_id, new_position_id);
    }
    fn swap_pane_positions(&mut self, pane_id: PaneId, other_pane_id: PaneId) {
        let Some((prev_geom, prev_geom_override)) = self
            .panes
            .get(&pane_id)
            .map(|p| (p.position_and_size(), p.geom_override()))
        else {
            log::error!("Cannot move pane {:?}: pane not found", pane_id);
            return;
        };
        let Some((next_geom, next_geom_override)) = self
            .panes
            .get(&other_pane_id)
            .map(|p| (p.position_and_size(), p.geom_override()))
        else {
            log::error!("Cannot move pane {:?}: pane not found", other_pane_id);
            return;
        };
        if let Some(new_position) = self.panes.get_mut(&other_pane_id) {
            new_position.set_geom(prev_geom);
            if let Some(geom) = prev_geom_override {
                new_position.set_geom_override(geom);
            }
            resize_pty!(
                new_position,
                self.os_api,
                self.senders,
                self.character_cell_size
            )
            .non_fatal();
            new_position.set_should_render(true);
        }
        if let Some(current_position) = self.panes.get_mut(&pane_id) {
            current_position.set_geom(next_geom);
            if let Some(geom) = next_geom_override {
                current_position.set_geom_override(geom);
            }
            resize_pty!(
                current_position,
                self.os_api,
                self.senders,
                self.character_cell_size
            )
            .non_fatal();
            current_position.set_should_render(true);
        }
        self.reapply_pane_focus();
        self.set_pane_frames(self.pane_frame_style);
    }
    pub fn move_active_pane_down(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.move_pane_down(active_pane_id);
        }
    }
    pub fn move_pane_down(&mut self, pane_id: PaneId) {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let next_index = pane_grid
            .next_selectable_pane_id_below(&pane_id, false)
            .or_else(|| pane_grid.progress_stack_down_if_in_stack(&pane_id));
        if let Some(p) = next_index {
            self.swap_pane_positions(pane_id, p);
        }
    }
    pub fn move_active_pane_left(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.move_pane_left(active_pane_id);
        }
    }
    pub fn move_pane_left(&mut self, pane_id: PaneId) {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let next_index = pane_grid.next_selectable_pane_id_to_the_left(&pane_id);
        if let Some(p) = next_index {
            self.swap_pane_positions(pane_id, p);
        }
    }
    pub fn move_active_pane_right(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.move_pane_right(active_pane_id);
        }
    }
    pub fn move_pane_right(&mut self, pane_id: PaneId) {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let next_index = pane_grid.next_selectable_pane_id_to_the_right(&pane_id);
        if let Some(p) = next_index {
            self.swap_pane_positions(pane_id, p);
        }
    }
    pub fn move_active_pane_up(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.move_pane_up(active_pane_id);
        }
    }
    pub fn move_pane_up(&mut self, pane_id: PaneId) {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let next_index = pane_grid
            .next_selectable_pane_id_above(&pane_id, false)
            .or_else(|| pane_grid.progress_stack_up_if_in_stack(&pane_id));
        if let Some(p) = next_index {
            self.swap_pane_positions(pane_id, p);
        }
    }
    pub fn move_clients_out_of_pane(&mut self, pane_id: PaneId) {
        let active_panes: Vec<(ClientId, PaneId)> = self
            .active_panes
            .iter()
            .map(|(cid, pid)| (*cid, *pid))
            .collect();
        let clients_need_to_be_moved = active_panes.iter().any(|(_c_id, p_id)| *p_id == pane_id);
        if !clients_need_to_be_moved {
            return;
        }

        // find the most recently active pane
        let mut next_active_pane_candidates: Vec<(&PaneId, &Box<dyn Pane>)> = self
            .panes
            .iter()
            .filter(|(p_id, p)| !self.panes_to_hide.contains(p_id) && p.selectable())
            .collect();
        next_active_pane_candidates.sort_by(|(_pane_id_a, pane_a), (_pane_id_b, pane_b)| {
            pane_a.active_at().cmp(&pane_b.active_at())
        });
        let next_active_pane_id = next_active_pane_candidates
            .last()
            .map(|(pane_id, _pane)| **pane_id);
        let last_active_pane_id = next_active_pane_candidates
            .iter()
            .rev()
            .nth(1)
            .map(|(pane_id, _pane)| **pane_id);

        match next_active_pane_id {
            Some(next_active_pane_id) => {
                if self
                    .panes
                    .get(&next_active_pane_id)
                    .map(|p| p.current_geom().is_stacked())
                    .unwrap_or(false)
                {
                    self.expand_pane_in_stack(next_active_pane_id);
                }
                for (client_id, active_pane_id) in active_panes {
                    if active_pane_id == pane_id {
                        self.active_panes
                            .insert(client_id, next_active_pane_id, &mut self.panes);
                        if let Some(last_active_pane_id) = last_active_pane_id {
                            self.active_panes
                                .set_last_pane(client_id, last_active_pane_id);
                        }
                    }
                }
            },
            None => self.active_panes.clear(&mut self.panes),
        }
    }
    fn move_clients_out_of_pane_to(&mut self, pane_id: PaneId, next_active_pane_id: PaneId) {
        let active_panes: Vec<(ClientId, PaneId)> = self
            .active_panes
            .iter()
            .map(|(cid, pid)| (*cid, *pid))
            .collect();
        if !active_panes
            .iter()
            .any(|(_client_id, active_pane_id)| *active_pane_id == pane_id)
        {
            return;
        }

        if self
            .panes
            .get(&next_active_pane_id)
            .map(|p| p.current_geom().is_stacked())
            .unwrap_or(false)
        {
            self.expand_pane_in_stack(next_active_pane_id);
        }
        let last_active_pane_id =
            self.most_recent_selectable_pane_id_excluding(&[pane_id, next_active_pane_id]);
        for (client_id, active_pane_id) in active_panes {
            if active_pane_id == pane_id {
                self.active_panes
                    .insert(client_id, next_active_pane_id, &mut self.panes);
                if let Some(last_active_pane_id) = last_active_pane_id {
                    self.active_panes
                        .set_last_pane(client_id, last_active_pane_id);
                }
            }
        }
    }

    fn most_recent_selectable_pane_id_excluding(&self, pane_ids: &[PaneId]) -> Option<PaneId> {
        self.panes
            .iter()
            .filter(|(pane_id, pane)| {
                !pane_ids.contains(pane_id)
                    && !self.panes_to_hide.contains(pane_id)
                    && pane.selectable()
            })
            .max_by_key(|(_pane_id, pane)| pane.active_at())
            .map(|(pane_id, _pane)| *pane_id)
    }

    pub fn extract_pane(&mut self, pane_id: PaneId) -> Option<Box<dyn Pane>> {
        self.reset_boundaries();
        self.panes_to_hide.forget(&pane_id);
        self.panes.remove(&pane_id)
    }
    pub fn remove_pane(&mut self, pane_id: PaneId) -> Option<Box<dyn Pane>> {
        match self.remove_acme_pane(pane_id) {
            Ok(Some(closed_pane)) => return Some(closed_pane),
            Ok(None) => {},
            Err(e) => {
                Err::<(), _>(e)
                    .with_context(|| format!("failed to remove Acme pane {pane_id:?}"))
                    .non_fatal();
            },
        }

        let closed_logical_position = self
            .panes
            .get(&pane_id)
            .and_then(|pane| pane.position_and_size().logical_position);
        let neighbors_already_hold_its_space =
            self.panes_to_hide.is_covered(&pane_id) && self.fullscreen_is_active != Some(pane_id);
        if neighbors_already_hold_its_space {
            self.hand_collapsed_pane_constraints_to_neighbors(pane_id);
        }
        self.panes_to_hide.forget(&pane_id);
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let closed_pane = if neighbors_already_hold_its_space {
            let closed_pane = self.panes.remove(&pane_id);
            self.move_clients_out_of_pane(pane_id);
            self.set_pane_frames(self.pane_frame_style);
            closed_pane
        } else if pane_grid.fill_space_over_pane(pane_id) {
            // successfully filled space over pane
            let closed_pane = self.panes.remove(&pane_id);
            self.move_clients_out_of_pane(pane_id);
            self.set_pane_frames(self.pane_frame_style);
            closed_pane
        } else {
            let closed_pane = self.panes.remove(&pane_id);
            if closed_pane
                .as_ref()
                .map(|p| p.selectable())
                .unwrap_or(false)
            {
                // this is a bit of a roundabout way to say: this is the last pane and so the tab
                // should be destroyed
                self.active_panes.clear(&mut self.panes);
            }
            closed_pane
        };
        if let Some(closed_logical_position) = closed_logical_position {
            for pane in self.panes.values_mut() {
                let mut geom = pane.position_and_size();
                if geom
                    .logical_position
                    .is_some_and(|position| position > closed_logical_position)
                {
                    geom.logical_position = geom.logical_position.map(|position| position - 1);
                    pane.set_geom(geom);
                }
            }
        }
        closed_pane
    }
    pub fn hold_pane(
        &mut self,
        pane_id: PaneId,
        exit_status: Option<i32>,
        is_first_run: bool,
        run_command: RunCommand,
    ) {
        self.panes
            .get_mut(&pane_id)
            .map(|p| p.hold(exit_status, is_first_run, run_command));
    }
    pub fn panes_to_hide_contains(&self, pane_id: PaneId) -> bool {
        self.panes_to_hide.contains(&pane_id)
    }
    pub fn fullscreen_is_active(&self) -> bool {
        self.fullscreen_is_active.is_some()
    }
    pub fn fullscreen_pane_id(&self) -> Option<PaneId> {
        self.fullscreen_is_active
    }
    pub fn fullscreen_covers_ui(&self) -> bool {
        *self.fullscreen_covers_ui.borrow()
    }
    pub fn unset_fullscreen(&mut self) {
        if let Some(fullscreen_pane_id) = self.fullscreen_is_active {
            for pane_id in self.panes_to_hide.unset_fullscreen() {
                if let Some(pane) = self.get_pane_mut(pane_id) {
                    pane.set_should_render(true);
                    pane.set_should_render_boundaries(true);
                }
            }
            let viewport = *self.viewport.borrow();
            for pane in self.panes.values_mut() {
                if !is_inside_viewport(&viewport, pane) {
                    pane.reset_size_and_position_override();
                }
            }
            if let Some(fullscreen_pane) = self.get_pane_mut(fullscreen_pane_id) {
                fullscreen_pane.reset_size_and_position_override();
            }
            *self.fullscreen_covers_ui.borrow_mut() = false;
            self.rerun_layout_solver_and_rerender();
            self.fullscreen_is_active = None;
        }
    }
    pub fn toggle_active_pane_fullscreen(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.toggle_pane_fullscreen(active_pane_id);
        }
    }

    pub fn toggle_active_pane_no_ui_fullscreen(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.toggle_pane_no_ui_fullscreen(active_pane_id);
        }
    }

    pub fn toggle_pane_fullscreen(&mut self, pane_id: PaneId) {
        if self.fullscreen_is_active.is_some() {
            let was_no_ui = *self.fullscreen_covers_ui.borrow();
            self.unset_fullscreen();
            if was_no_ui {
                self.set_fullscreen(pane_id, false);
            }
        } else {
            self.set_fullscreen(pane_id, false);
        }
    }

    pub fn toggle_pane_no_ui_fullscreen(&mut self, pane_id: PaneId) {
        if self.fullscreen_is_active.is_some() {
            let was_no_ui = *self.fullscreen_covers_ui.borrow();
            self.unset_fullscreen();
            if !was_no_ui {
                self.set_fullscreen(pane_id, true);
            }
        } else {
            self.set_fullscreen(pane_id, true);
        }
    }

    fn set_fullscreen(&mut self, pane_id: PaneId, covers_ui: bool) {
        let covered = self.panes_covered_by_fullscreen(pane_id, covers_ui);
        if covered.is_empty() && !covers_ui {
            return;
        }
        self.panes_to_hide.set_fullscreen(pane_id, covered);
        if covers_ui {
            self.expand_pane_over_whole_display(pane_id);
        } else {
            self.pin_panes_outside_viewport_in_place();
            self.expand_pane_over_whole_viewport(pane_id);
        }
        self.focus_pane_for_all_clients(pane_id);
        self.fullscreen_is_active = Some(pane_id);
        *self.fullscreen_covers_ui.borrow_mut() = covers_ui;
        self.rerun_layout_solver_and_rerender();
    }

    fn panes_covered_by_fullscreen(
        &self,
        fullscreen_pane_id: PaneId,
        covers_ui: bool,
    ) -> HashSet<PaneId> {
        let viewport = *self.viewport.borrow();
        self.panes
            .iter()
            .filter(|(id, pane)| {
                **id != fullscreen_pane_id && (covers_ui || is_inside_viewport(&viewport, pane))
            })
            .map(|(id, _)| *id)
            .collect()
    }

    fn pin_panes_outside_viewport_in_place(&mut self) {
        let viewport = *self.viewport.borrow();
        for pane in self.panes.values_mut() {
            if !is_inside_viewport(&viewport, pane) {
                pane.set_geom_override(pane.position_and_size());
            }
        }
    }

    fn expand_pane_over_whole_display(&mut self, pane_id: PaneId) {
        let display_area = { *self.display_area.borrow() };
        self.expand_pane_over_area(pane_id, 0, 0, display_area.rows, display_area.cols);
    }

    fn expand_pane_over_whole_viewport(&mut self, pane_id: PaneId) {
        let viewport = { *self.viewport.borrow() };
        self.expand_pane_over_area(
            pane_id,
            viewport.x,
            viewport.y,
            viewport.rows,
            viewport.cols,
        );
    }

    fn expand_pane_over_area(
        &mut self,
        pane_id: PaneId,
        x: usize,
        y: usize,
        rows: usize,
        cols: usize,
    ) {
        if let Some(pane) = self.get_pane_mut(pane_id) {
            let mut expanded_geom = PaneGeom {
                x,
                y,
                ..Default::default()
            };
            expanded_geom.rows.set_inner(rows);
            expanded_geom.cols.set_inner(cols);
            pane.set_geom_override(expanded_geom);
        }
    }

    fn rerun_layout_solver_and_rerender(&mut self) {
        self.set_force_render();
        let display_area = *self.display_area.borrow();
        self.resize(display_area);
    }

    pub(crate) fn reenter_active_pane_fullscreen(&mut self, client_id: ClientId, covers_ui: bool) {
        if covers_ui {
            self.toggle_active_pane_no_ui_fullscreen(client_id);
        } else {
            self.toggle_active_pane_fullscreen(client_id);
        }
    }

    pub fn focus_pane_left_fullscreen(&mut self, client_id: ClientId) -> bool {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        let ret = self.move_focus_left(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
        return ret;
    }

    pub fn focus_pane_right_fullscreen(&mut self, client_id: ClientId) -> bool {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        let ret = self.move_focus_right(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
        return ret;
    }

    pub fn focus_pane_up_fullscreen(&mut self, client_id: ClientId) -> bool {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        let ret = self.move_focus_up(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
        return ret;
    }

    pub fn focus_pane_down_fullscreen(&mut self, client_id: ClientId) -> bool {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        let ret = self.move_focus_down(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
        return ret;
    }

    pub fn switch_next_pane_fullscreen(&mut self, client_id: ClientId) {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        self.focus_next_pane(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
    }

    pub fn switch_prev_pane_fullscreen(&mut self, client_id: ClientId) {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        self.focus_previous_pane(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
    }

    pub fn switch_last_pane_fullscreen(&mut self, client_id: ClientId) {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        self.focus_last_pane(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
    }

    pub fn panes_to_hide_count(&self) -> usize {
        self.panes_to_hide.len()
    }
    pub fn visible_panes_count(&self) -> usize {
        self.panes.len().saturating_sub(self.panes_to_hide.len())
    }
    /// Take a pane out of the layout's space, or put it back, and say whether that changed
    /// anything.
    ///
    /// A collapsed pane drops out of the constraint solve, so its neighbors grow over the
    /// space it held. It keeps its size constraint the whole time, so expanding gives back
    /// exactly the row or column the layout asked for rather than an approximation of it.
    ///
    /// The caller relays out the tab afterwards, which is also where the pane's geometry is
    /// kept current: see `take_collapsed_panes`.
    pub fn set_pane_collapsed(&mut self, pane_id: PaneId, collapsed: bool) -> bool {
        if !collapsed {
            return self.panes_to_hide.unset_covered(&pane_id);
        }
        if !self.panes_to_hide.set_covered(pane_id) {
            return false;
        }
        let another_pane_can_take_focus = self.panes.iter().any(|(id, pane)| {
            *id != pane_id && pane.selectable() && !self.panes_to_hide.contains(id)
        });
        if another_pane_can_take_focus {
            self.move_clients_out_of_pane(pane_id);
        }
        true
    }
    pub fn serialization_geoms_with_collapsed_panes_expanded(&self) -> HashMap<PaneId, PaneGeom> {
        let collapsed_spaces: Vec<PaneGeom> = self
            .panes_to_hide
            .covered()
            .filter_map(|pane_id| self.panes.get(pane_id))
            .map(|pane| pane.position_and_size())
            .collect();
        self.geoms_with_spaces_given_back(&collapsed_spaces)
    }
    fn geoms_with_spaces_given_back(
        &self,
        collapsed_spaces: &[PaneGeom],
    ) -> HashMap<PaneId, PaneGeom> {
        let mut geoms: HashMap<PaneId, PaneGeom> = HashMap::new();
        if collapsed_spaces.is_empty() {
            return geoms;
        }
        let mut stacks: BTreeMap<usize, Vec<(PaneId, PaneGeom)>> = BTreeMap::new();
        let mut standalone_panes = vec![];
        for (pane_id, pane) in &self.panes {
            if self.panes_to_hide.is_covered(pane_id) {
                continue;
            }
            let geom = pane.position_and_size();
            match geom.stacked {
                Some(stack_id) => stacks
                    .entry(stack_id)
                    .or_insert_with(Vec::new)
                    .push((*pane_id, geom)),
                None => standalone_panes.push((*pane_id, geom)),
            }
        }
        for (pane_id, geom) in standalone_panes {
            let mut expanded = geom;
            for space in collapsed_spaces {
                if let Some(shrunk) = shrink_off_collapsed_space(expanded, space) {
                    expanded = shrunk;
                }
            }
            if expanded != geom {
                geoms.insert(pane_id, expanded);
            }
        }
        for (_stack_id, mut members) in stacks {
            members.sort_by_key(|(_, geom)| geom.y);
            let Some(stack_geom) = bounding_geom_of_stack(&members) else {
                continue;
            };
            let mut expanded = stack_geom;
            for space in collapsed_spaces {
                if let Some(shrunk) = shrink_off_collapsed_space(expanded, space) {
                    expanded = shrunk;
                }
            }
            if expanded == stack_geom {
                continue;
            }
            for (pane_id, geom) in fit_stack_members_into(&members, expanded) {
                geoms.insert(pane_id, geom);
            }
        }
        geoms
    }
    fn hand_collapsed_pane_constraints_to_neighbors(&mut self, pane_id: PaneId) {
        let Some(space) = self
            .panes
            .get(&pane_id)
            .map(|pane| pane.position_and_size())
        else {
            return;
        };
        let expanded_geoms = self.geoms_with_spaces_given_back(&[space]);
        let mut row_gains = vec![];
        let mut col_gains = vec![];
        for (neighbor_id, expanded) in &expanded_geoms {
            let Some(current) = self.panes.get(neighbor_id).map(|p| p.position_and_size()) else {
                continue;
            };
            let row_gain = current
                .rows
                .as_usize()
                .saturating_sub(expanded.rows.as_usize());
            let col_gain = current
                .cols
                .as_usize()
                .saturating_sub(expanded.cols.as_usize());
            if row_gain > 0 && current.rows.is_percent() {
                row_gains.push((*neighbor_id, row_gain));
            }
            if col_gain > 0 && current.cols.is_percent() {
                col_gains.push((*neighbor_id, col_gain));
            }
        }
        let distribute = |gains: &[(PaneId, usize)], freed_percent: Option<f64>| {
            let total_gain: usize = gains.iter().map(|(_, gain)| gain).sum();
            freed_percent
                .filter(|_| total_gain > 0)
                .map(|freed_percent| {
                    gains
                        .iter()
                        .map(|(id, gain)| (*id, freed_percent * *gain as f64 / total_gain as f64))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        for (neighbor_id, share) in distribute(&row_gains, space.rows.as_percent()) {
            if let Some(neighbor) = self.panes.get_mut(&neighbor_id) {
                let mut geom = neighbor.position_and_size();
                if let Some(percent) = geom.rows.as_percent() {
                    geom.rows.set_percent(percent + share);
                    neighbor.set_geom(geom);
                }
            }
        }
        for (neighbor_id, share) in distribute(&col_gains, space.cols.as_percent()) {
            if let Some(neighbor) = self.panes.get_mut(&neighbor_id) {
                let mut geom = neighbor.position_and_size();
                if let Some(percent) = geom.cols.as_percent() {
                    geom.cols.set_percent(percent + share);
                    neighbor.set_geom(geom);
                }
            }
        }
    }
    pub fn pane_is_collapsed(&self, pane_id: &PaneId) -> bool {
        self.panes_to_hide.is_covered(pane_id)
    }
    /// Let the collapsed panes take part in the next solve, and hand them back so the caller
    /// can collapse them again over the result.
    ///
    /// Being filtered out of the solve is what stops a collapsed pane from holding space, but
    /// it also means nothing writes geometry to it, so across a resize or a relayout it would
    /// be left describing a display area that no longer exists. That is worse than merely
    /// stale: the solver reconstructs the layout tree from where the panes currently sit, so
    /// one pane in the wrong place gives the next solve a tree that does not match the screen.
    /// Solving with them and then collapsing again over the answer keeps their geometry
    /// current for the moment they are expanded.
    ///
    /// Paired with `restore_collapsed_panes`. Nesting is safe: the inner call finds nothing
    /// left to take and restores nothing.
    pub fn take_collapsed_panes(&mut self) -> CoveredPanes {
        self.panes_to_hide.take_covered()
    }
    /// Put back what `take_collapsed_panes` took, and say whether there was anything to put
    /// back. The caller solves again when there was, so the neighbors reclaim the space.
    ///
    /// A pane that closed while the set was taken out was never forgotten by `panes_to_hide`,
    /// so anything that is no longer here is dropped on the way in.
    pub fn restore_collapsed_panes(&mut self, mut collapsed: CoveredPanes) -> bool {
        let panes = &self.panes;
        collapsed.retain(|pane_id| panes.contains_key(pane_id));
        if collapsed.is_empty() {
            return false;
        }
        self.panes_to_hide.restore_covered(collapsed);
        true
    }
    pub fn set_bar_hidden(&mut self, pane_id: PaneId, hidden: bool) -> bool {
        if !self.panes.contains_key(&pane_id) {
            return false;
        }
        if !hidden {
            let holds_no_space_of_its_own = self.panes_to_hide.is_hidden_bar(&pane_id)
                && !self.panes_to_hide.is_collapsed(&pane_id);
            if holds_no_space_of_its_own {
                self.give_space_back_to(pane_id);
            }
            return self.panes_to_hide.unset_hidden_bar(&pane_id);
        }
        if self.panes_to_hide.is_hidden_bar(&pane_id) {
            return false;
        }
        let changed = self.panes_to_hide.set_hidden_bar(pane_id);
        if changed {
            self.move_clients_out_of_pane(pane_id);
        }
        changed
    }
    fn give_space_back_to(&mut self, pane_id: PaneId) {
        let Some(space) = self
            .panes
            .get(&pane_id)
            .map(|pane| pane.position_and_size())
        else {
            return;
        };
        for (neighbor_id, geom) in self.geoms_with_spaces_given_back(&[space]) {
            if neighbor_id == pane_id {
                continue;
            }
            if let Some(neighbor) = self.panes.get_mut(&neighbor_id) {
                neighbor.set_geom(geom);
            }
        }
    }
    pub fn pane_is_hidden_bar(&self, pane_id: &PaneId) -> bool {
        self.panes_to_hide.is_hidden_bar(pane_id)
    }
    pub fn hidden_bar_ids(&self) -> Vec<PaneId> {
        self.panes
            .keys()
            .filter(|pane_id| self.panes_to_hide.is_hidden_bar(pane_id))
            .copied()
            .collect()
    }
    pub fn unfocus_all_panes(&mut self) {
        let connected_clients = self.connected_clients.borrow().clone();
        self.active_panes
            .unfocus_all_panes(&mut self.panes, &connected_clients);
    }
    pub fn focus_all_panes(&mut self) {
        let connected_clients = self.connected_clients.borrow().clone();
        self.active_panes
            .focus_all_panes(&mut self.panes, &connected_clients);
    }
    pub fn drain(&mut self) -> BTreeMap<PaneId, Box<dyn Pane>> {
        self.unset_fullscreen();
        match self.panes.iter().next().map(|(pid, _p)| *pid) {
            Some(first_pid) => self.panes.split_off(&first_pid),
            None => BTreeMap::new(),
        }
    }
    pub fn active_panes(&self) -> ActivePanes {
        self.active_panes.clone()
    }
    pub fn set_active_panes(&mut self, active_panes: ActivePanes) {
        self.active_panes = active_panes;
    }
    pub fn move_client_focus_to_existing_panes(&mut self) {
        let existing_pane_ids: Vec<PaneId> = self.panes.keys().copied().collect();
        let nonexisting_panes_that_are_focused = self
            .active_panes
            .values()
            .filter(|pane_id| !existing_pane_ids.contains(pane_id))
            .copied()
            .collect::<Vec<_>>();
        for pane_id in nonexisting_panes_that_are_focused {
            self.move_clients_out_of_pane(pane_id);
        }
    }
    pub fn move_clients_between_panes(&mut self, from_pane_id: PaneId, to_pane_id: PaneId) {
        let clients_in_pane: Vec<ClientId> = self
            .active_panes
            .iter()
            .filter(|(_cid, pid)| **pid == from_pane_id)
            .map(|(cid, _pid)| *cid)
            .collect();
        for client_id in clients_in_pane {
            self.active_panes.remove(&client_id, &mut self.panes);
            self.active_panes
                .insert(client_id, to_pane_id, &mut self.panes);
        }
    }
    fn reset_boundaries(&mut self) {
        self.client_id_to_boundaries.clear();
    }
    pub fn get_plugin_pane_id(&self, run_plugin_or_alias: &RunPluginOrAlias) -> Option<PaneId> {
        self.panes
            .iter()
            .find(|(_id, pane)| run_plugin_or_alias.is_equivalent_to_run(pane.invoked_with()))
            .map(|(id, _)| *id)
    }
    pub fn pane_info(&self, current_pane_group: &HashMap<ClientId, Vec<PaneId>>) -> Vec<PaneInfo> {
        let mut pane_infos = vec![];
        for (pane_id, pane) in self.panes.iter() {
            let mut pane_info_for_pane = pane_info_for_pane(pane_id, pane, &current_pane_group);
            let is_focused = self.active_panes.pane_id_is_focused(pane_id);
            pane_info_for_pane.is_floating = false;
            pane_info_for_pane.is_suppressed = false;
            pane_info_for_pane.is_collapsed = self.panes_to_hide.is_covered(pane_id);
            pane_info_for_pane.is_focused = is_focused;
            pane_info_for_pane.is_fullscreen = is_focused && self.fullscreen_is_active();
            pane_infos.push(pane_info_for_pane);
        }
        pane_infos
    }

    pub fn pane_id_is_focused(&self, pane_id: &PaneId) -> bool {
        self.active_panes.pane_id_is_focused(pane_id)
    }

    pub fn update_pane_themes(&mut self, theme: Styling) {
        self.style.colors = theme;
        for pane in self.panes.values_mut() {
            pane.update_theme(theme);
        }
    }
    pub fn update_pane_arrow_fonts(&mut self, should_support_arrow_fonts: bool) {
        for pane in self.panes.values_mut() {
            pane.update_arrow_fonts(should_support_arrow_fonts);
        }
    }
    pub fn update_pane_kitty_host_support(&mut self, supported: KittyHostSupport) {
        for pane in self.panes.values_mut() {
            pane.update_kitty_host_support(supported);
        }
    }
    pub fn update_pane_sixel_host_support(&mut self, supported: bool) {
        for pane in self.panes.values_mut() {
            pane.update_sixel_host_support(supported);
        }
    }
    pub fn update_pane_rounded_corners(&mut self, rounded_corners: bool) {
        self.style.rounded_corners = rounded_corners;
        for pane in self.panes.values_mut() {
            pane.update_rounded_corners(rounded_corners);
        }
    }
    pub fn update_border_styles(
        &mut self,
        border_style: BorderStyle,
        floating_border_style: BorderStyle,
    ) {
        self.style.border_style = border_style;
        self.style.floating_border_style = floating_border_style;
        for pane in self.panes.values_mut() {
            pane.invalidate_frame_cache();
        }
    }
    pub fn stack_panes(
        &mut self,
        root_pane_id: PaneId,
        pane_count_in_stack: usize,
    ) -> Vec<PaneGeom> {
        StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
            .new_stack(root_pane_id, pane_count_in_stack)
    }
    fn is_connected(&self, client_id: &ClientId) -> bool {
        self.connected_clients.borrow().contains(&client_id)
    }
    pub fn stacked_pane_ids_under_and_over_flexible_panes(
        &mut self,
    ) -> Result<(HashSet<PaneId>, HashSet<PaneId>)> {
        StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
            .stacked_pane_ids_under_and_over_flexible_panes()
    }
    pub fn next_selectable_pane_id_above(&mut self, pane_id: &PaneId) -> Option<PaneId> {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let include_panes_in_stack = true;
        pane_grid.next_selectable_pane_id_above(&pane_id, include_panes_in_stack)
    }
    pub fn next_selectable_pane_id_below(&mut self, pane_id: &PaneId) -> Option<PaneId> {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let include_panes_in_stack = true;
        pane_grid.next_selectable_pane_id_below(&pane_id, include_panes_in_stack)
    }
    pub fn next_selectable_pane_id_to_the_left(&mut self, pane_id: &PaneId) -> Option<PaneId> {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        pane_grid.next_selectable_pane_id_to_the_left(&pane_id)
    }
    pub fn next_selectable_pane_id_to_the_right(&mut self, pane_id: &PaneId) -> Option<PaneId> {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        pane_grid.next_selectable_pane_id_to_the_right(&pane_id)
    }

    /// Return whether a pane belongs to the current Acme layout.
    pub fn pane_is_in_acme_column(&self, pane_id: PaneId) -> bool {
        self.acme_columns()
            .map(|columns| columns.iter().any(|column| column.contains_pane(pane_id)))
            .unwrap_or(false)
    }

    /// Return the Acme pane whose rendered title owns this screen position.
    pub fn acme_title_pane_id_at_position(&self, position: &Position) -> Option<PaneId> {
        self.acme_title_hit_at_position(position)
            .map(|(pane_id, _, _)| pane_id)
    }

    /// Return the Acme pane whose title button owns this screen position.
    pub fn acme_title_button_pane_id_at_position(&self, position: &Position) -> Option<PaneId> {
        let (pane_id, _, geom) = self.acme_title_hit_at_position(position)?;
        let button_column = geom.x + ACME_TITLE_BUTTON_COLUMN_OFFSET;
        if position.column() >= button_column.saturating_sub(1)
            && position.column() <= button_column + 1
        {
            Some(pane_id)
        } else {
            None
        }
    }

    /// Return the pane whose Acme title wrap indicator owns this screen position.
    pub fn acme_wrap_indicator_pane_id_at_position(&self, position: &Position) -> Option<PaneId> {
        let (pane_id, _, geom) = self.acme_title_hit_at_position(position)?;
        let pane = self.panes.get(&pane_id)?;
        pane.display_wrap_enabled()?;
        let status_trailing_spaces = 1 + usize::from(
            pane.get_content_offset().right != 0 && !self.pane_frame_style.draws_full_frames(),
        );
        let wrap_indicator_column =
            pane_title_wrap_indicator_column(geom.cols.as_usize(), status_trailing_spaces)?;
        (position.column() == geom.x + wrap_indicator_column).then_some(pane_id)
    }

    /// Return the screen-cell position of an Acme pane's title button.
    pub fn acme_title_button_position(&self, pane_id: PaneId) -> Option<Position> {
        let (title_y, left, right) = self.acme_title_line_and_column_bounds(pane_id)?;
        Some(Position {
            line: Line(title_y as isize),
            column: Column(
                left.saturating_add(ACME_TITLE_BUTTON_COLUMN_OFFSET)
                    .clamp(left, right),
            ),
        })
    }

    /// Return the screen-cell position of an Acme pane's title at this column.
    pub fn acme_title_position_at_column(
        &self,
        pane_id: PaneId,
        column: usize,
    ) -> Option<Position> {
        let (title_y, left, right) = self.acme_title_line_and_column_bounds(pane_id)?;
        Some(Position {
            line: Line(title_y as isize),
            column: Column(column.clamp(left, right)),
        })
    }

    fn acme_title_line_and_column_bounds(&self, pane_id: PaneId) -> Option<(usize, usize, usize)> {
        if !self.pane_frame_style.draws_titles() {
            return None;
        }
        let columns = self.acme_columns().ok()?;
        let previous_line_title_pane_ids = acme_previous_line_title_pane_ids(&columns);
        let pane_geometry = columns
            .iter()
            .flat_map(|column| column.pane_geometries.iter())
            .find(|pane_geometry| pane_geometry.pane_id == pane_id)?;
        let title_y = if previous_line_title_pane_ids.contains(&pane_id) {
            pane_geometry.geom.y.saturating_sub(1)
        } else {
            pane_geometry.geom.y
        };
        let left = pane_geometry.geom.x;
        let right = left.checked_add(pane_geometry.geom.cols.as_usize().checked_sub(1)?)?;

        Some((title_y, left, right))
    }

    /// Return the resize edge represented by an Acme pane title at this position.
    pub fn acme_title_edge_at_position(
        &self,
        pane_id: PaneId,
        position: &Position,
    ) -> Option<PaneEdge> {
        let (title_pane_id, pane_index, _geom) = self.acme_title_hit_at_position(position)?;
        if title_pane_id != pane_id {
            return None;
        }
        let column = self
            .acme_columns()
            .ok()?
            .into_iter()
            .find(|column| column.contains_pane(pane_id))?;
        if column.pane_geometries.len() <= 1 {
            return None;
        }
        if pane_index == 0 {
            None
        } else {
            Some(PaneEdge::Top)
        }
    }

    fn acme_title_hit_at_position(&self, position: &Position) -> Option<(PaneId, usize, PaneGeom)> {
        if !self.pane_frame_style.draws_titles() {
            return None;
        }
        let columns = self.acme_columns().ok()?;
        let previous_line_title_pane_ids = acme_previous_line_title_pane_ids(&columns);
        for column in columns {
            if position.column() < column.x || position.column() >= column.x + column.cols {
                continue;
            }
            for (pane_index, pane_geometry) in column.pane_geometries.iter().enumerate().rev() {
                let title_y = if previous_line_title_pane_ids.contains(&pane_geometry.pane_id) {
                    pane_geometry.geom.y.saturating_sub(1)
                } else {
                    pane_geometry.geom.y
                };
                if position.line() == title_y as isize {
                    return Some((pane_geometry.pane_id, pane_index, pane_geometry.geom));
                }
            }
        }
        None
    }

    fn acme_columns(&self) -> Result<Vec<AcmeColumn>> {
        let viewport = *self.viewport.borrow();
        let multi_member_stack_ids = self.multi_member_stack_ids();
        let mut grouped_panes: BTreeMap<(usize, usize), Vec<AcmePaneGeometry>> = BTreeMap::new();
        for (pane_id, pane) in &self.panes {
            if self.panes_to_hide.contains(pane_id) || !pane.selectable() {
                continue;
            }
            let geom = pane.position_and_size();
            if !pane_geom_is_inside_viewport(&viewport, &geom) {
                continue;
            }
            if geom.stacked.is_some_and(|id| multi_member_stack_ids.contains(&id)) {
                return Err(anyhow!("Acme columns cannot contain multi-pane stacks"));
            }
            grouped_panes
                .entry((geom.x, geom.cols.as_usize()))
                .or_default()
                .push(AcmePaneGeometry {
                    pane_id: *pane_id,
                    geom,
                });
        }
        if grouped_panes.is_empty() {
            return Err(anyhow!("No tiled panes in viewport"));
        }

        let mut columns = vec![];
        for ((x, cols), mut pane_geometries) in grouped_panes {
            pane_geometries.sort_by_key(|pane_geometry| pane_geometry.geom.y);
            let mut next_y = viewport.y;
            for pane_geometry in &pane_geometries {
                if pane_geometry.geom.x != x || pane_geometry.geom.cols.as_usize() != cols {
                    return Err(anyhow!("Pane width changed inside Acme column"));
                }
                if pane_geometry.geom.y != next_y {
                    return Err(anyhow!("Acme column panes must be vertically contiguous"));
                }
                next_y += pane_geometry.geom.rows.as_usize();
            }
            if next_y != viewport.y + viewport.rows {
                return Err(anyhow!("Acme column does not fill the viewport height"));
            }
            columns.push(AcmeColumn {
                x,
                cols,
                pane_geometries,
            });
        }

        columns.sort_by_key(|column| column.x);
        let mut next_x = viewport.x;
        for column in &columns {
            if column.x != next_x {
                return Err(anyhow!("Acme columns must be horizontally contiguous"));
            }
            next_x += column.cols;
        }
        if next_x != viewport.x + viewport.cols {
            return Err(anyhow!("Acme columns do not fill the viewport width"));
        }
        Ok(columns)
    }

    fn can_equalize_column_count(&self, column_count: usize) -> bool {
        let viewport = *self.viewport.borrow();
        column_count > 0 && viewport.cols >= column_count * MIN_TERMINAL_WIDTH
    }

    fn can_equalize_acme_pane_rows(&self, row_heights: &[usize]) -> bool {
        if row_heights.is_empty() {
            return false;
        }
        let viewport = *self.viewport.borrow();
        let collapsed_pane_count = row_heights
            .iter()
            .filter(|&&rows| rows == ACME_COLLAPSED_PANE_ROWS)
            .count();
        let expanded_pane_count = row_heights.len() - collapsed_pane_count;
        if expanded_pane_count == 0 {
            viewport.rows >= row_heights.len() * MIN_TERMINAL_HEIGHT
        } else {
            viewport.rows
                >= collapsed_pane_count * ACME_COLLAPSED_PANE_ROWS
                    + expanded_pane_count * MIN_TERMINAL_HEIGHT
        }
    }

    fn apply_equalized_acme_column_widths(
        &mut self,
        column_pane_ids: &[Vec<PaneId>],
    ) -> Result<()> {
        if !self.can_equalize_column_count(column_pane_ids.len()) {
            return Err(anyhow!("Not enough room to equalize Acme columns"));
        }
        let viewport = *self.viewport.borrow();
        let widths = equalized_lengths(viewport.cols, column_pane_ids.len());
        let mut x = viewport.x;
        for (pane_ids, width) in column_pane_ids.iter().zip(widths) {
            let cols = percent_dimension(width, viewport.cols);
            for pane_id in pane_ids {
                let pane = self
                    .panes
                    .get_mut(pane_id)
                    .ok_or_else(|| anyhow!("Missing pane in Acme column"))?;
                let mut geom = pane.position_and_size();
                geom.x = x;
                geom.cols = cols;
                geom.stacked = None;
                pane.set_geom(geom);
            }
            x += width;
        }
        Ok(())
    }

    fn apply_equalized_acme_pane_rows(
        &mut self,
        column_pane_ids: &[PaneId],
        column_x: usize,
        column_width: usize,
    ) -> Result<()> {
        let viewport = *self.viewport.borrow();
        let existing_rows: Vec<usize> = column_pane_ids
            .iter()
            .map(|pane_id| {
                self.panes
                    .get(pane_id)
                    .map(|pane| pane.position_and_size().rows.as_usize())
                    .ok_or_else(|| anyhow!("Missing pane in Acme column"))
            })
            .collect::<Result<Vec<_>>>()?;
        if !self.can_equalize_acme_pane_rows(&existing_rows) {
            return Err(anyhow!("Not enough room to equalize Acme panes"));
        }
        let rows = equalized_acme_row_heights(&existing_rows, viewport.rows);
        let cols = percent_dimension(column_width, viewport.cols);
        let mut y = viewport.y;
        for (pane_id, pane_rows) in column_pane_ids.iter().zip(rows) {
            let pane = self
                .panes
                .get_mut(pane_id)
                .ok_or_else(|| anyhow!("Missing pane in Acme column"))?;
            let mut geom = pane.position_and_size();
            geom.x = column_x;
            geom.y = y;
            geom.cols = cols;
            geom.rows = acme_rows_dimension(pane_rows, viewport.rows);
            geom.stacked = None;
            pane.set_geom(geom);
            y += pane_rows;
        }
        Ok(())
    }
}

fn resize_percent_to_cells(percent: f64, full_size: usize) -> usize {
    if percent <= 0.0 || full_size == 0 {
        0
    } else {
        (((percent / 100.0) * full_size as f64).round() as usize).max(1)
    }
}

fn resize_acme_column_width(
    columns: &mut [AcmeColumn],
    column_index: usize,
    strategy: &ResizeStrategy,
    col_delta: usize,
    viewport: Viewport,
) -> Result<bool> {
    let column_count = columns.len();
    let resize_pair = match (strategy.resize, strategy.direction) {
        (Resize::Increase, Some(Direction::Right)) if column_index + 1 < column_count => {
            Some((column_index + 1, column_index))
        },
        (Resize::Decrease, Some(Direction::Right)) if column_index + 1 < column_count => {
            Some((column_index, column_index + 1))
        },
        (Resize::Increase, Some(Direction::Left)) => column_index
            .checked_sub(1)
            .map(|donor_index| (donor_index, column_index)),
        (Resize::Decrease, Some(Direction::Left)) => column_index
            .checked_sub(1)
            .map(|recipient_index| (column_index, recipient_index)),
        _ => None,
    };
    let Some((donor_index, recipient_index)) = resize_pair else {
        return Ok(false);
    };

    let width_delta = col_delta.min(columns[donor_index].cols.saturating_sub(MIN_TERMINAL_WIDTH));
    if width_delta == 0 {
        return Ok(false);
    }

    let mut widths: Vec<usize> = columns.iter().map(|column| column.cols).collect();
    widths[donor_index] -= width_delta;
    widths[recipient_index] += width_delta;

    let mut next_x = viewport.x;
    for (column, width) in columns.iter_mut().zip(widths) {
        column.x = next_x;
        column.cols = width;
        let cols = percent_dimension(width, viewport.cols);
        for pane_geometry in &mut column.pane_geometries {
            pane_geometry.geom.x = next_x;
            pane_geometry.geom.cols = cols;
            pane_geometry.geom.stacked = None;
        }
        next_x += width;
    }
    if next_x != viewport.x + viewport.cols {
        return Err(anyhow!("Acme columns do not fill the viewport width"));
    }
    Ok(true)
}

#[allow(clippy::borrowed_box)]
pub fn is_inside_viewport(viewport: &Viewport, pane: &Box<dyn Pane>) -> bool {
    let pane_position_and_size = pane.current_geom();
    pane_position_and_size.y >= viewport.y
        && pane_position_and_size.y + pane_position_and_size.rows.as_usize()
            <= viewport.y + viewport.rows
}

pub fn pane_geom_is_inside_viewport(viewport: &Viewport, geom: &PaneGeom) -> bool {
    geom.y >= viewport.y
        && geom.y + geom.rows.as_usize() <= viewport.y + viewport.rows
        && geom.x >= viewport.x
        && geom.x + geom.cols.as_usize() <= viewport.x + viewport.cols
}

fn shrink_off_collapsed_space(geom: PaneGeom, space: &PaneGeom) -> Option<PaneGeom> {
    let cols = (geom.x, geom.x + geom.cols.as_usize());
    let rows = (geom.y, geom.y + geom.rows.as_usize());
    let space_cols = (space.x, space.x + space.cols.as_usize());
    let space_rows = (space.y, space.y + space.rows.as_usize());
    let overlaps = cols.0 < space_cols.1
        && space_cols.0 < cols.1
        && rows.0 < space_rows.1
        && space_rows.0 < rows.1;
    if !overlaps {
        return None;
    }
    let mut shrunk = geom;
    if space_cols.0 <= cols.0 && cols.1 <= space_cols.1 {
        let (start, end) = shrink_span_off(rows, space_rows)?;
        shrunk.y = start;
        shrunk.rows.set_inner(end - start);
    } else if space_rows.0 <= rows.0 && rows.1 <= space_rows.1 {
        let (start, end) = shrink_span_off(cols, space_cols)?;
        shrunk.x = start;
        shrunk.cols.set_inner(end - start);
    } else {
        return None;
    }
    Some(shrunk)
}

fn shrink_span_off(
    (start, end): (usize, usize),
    (space_start, space_end): (usize, usize),
) -> Option<(usize, usize)> {
    let (new_start, new_end) = if start < space_start {
        (start, space_start.min(end))
    } else {
        (space_end.max(start), end)
    };
    if new_end > new_start {
        Some((new_start, new_end))
    } else {
        None
    }
}

fn bounding_geom_of_stack(members: &[(PaneId, PaneGeom)]) -> Option<PaneGeom> {
    let (_, first) = members.first()?;
    let (_, last) = members.last()?;
    let mut bounding = *first;
    bounding
        .rows
        .set_inner((last.y + last.rows.as_usize()).saturating_sub(first.y));
    Some(bounding)
}

fn fit_stack_members_into(
    members: &[(PaneId, PaneGeom)],
    stack_geom: PaneGeom,
) -> Vec<(PaneId, PaneGeom)> {
    let flexible_position = members
        .iter()
        .position(|(_, geom)| !geom.rows.is_fixed())
        .unwrap_or(0);
    let flexible_rows = stack_geom.rows.as_usize().saturating_sub(members.len()) + 1;
    members
        .iter()
        .enumerate()
        .map(|(i, (pane_id, geom))| {
            let mut fitted = *geom;
            fitted.x = stack_geom.x;
            fitted.cols.set_inner(stack_geom.cols.as_usize());
            if i == flexible_position {
                fitted.rows.set_inner(flexible_rows);
            }
            fitted.y = if i <= flexible_position {
                stack_geom.y + i
            } else {
                stack_geom.y + i + flexible_rows - 1
            };
            (*pane_id, fitted)
        })
        .collect()
}
