use crate::i18n::AppLanguage;
use crate::model::{EdgeId, MaterialId, PartId, Project};
use crate::viewport::QuadViewportController;
use crate::wizards::{
    add_doors_to_opening, add_drawers_to_opening, build_carcass, detect_opening_from_parts,
    fill_opening_shelves, CarcassParams, DoorStyle,
};
use egui::{Color32, RichText};
use glam::Vec3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardTab {
    Carcass,
    Shelves,
    Doors,
    Drawers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardDoorStyle {
    Overlay,
    HalfOverlay,
    Inset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlidePreset {
    BallBearing127,
    Undermount130,
    Custom,
}

/// Persistent UI state for the beginner-friendly 4-tab Assembly Wizard modal.
pub struct AssemblyWizardState {
    pub open: bool,
    pub tab: WizardTab,

    // Shared internal opening coordinates (mm) for Shelves / Doors / Drawers
    pub open_min: [f32; 3],
    pub open_max: [f32; 3],
    pub carcass_thick_mm: f32,
    pub show_manual_opening: bool,

    // Carcass tab
    pub carcass_name: String,
    pub carcass_w: f32,
    pub carcass_h: f32,
    pub carcass_d: f32,
    pub carcass_plinth: f32,
    pub carcass_origin: [f32; 3],
    pub carcass_include_back: bool,
    pub carcass_mat_id: Option<MaterialId>,
    pub carcass_back_mat_id: Option<MaterialId>,
    pub carcass_edge_id: Option<EdgeId>,

    // Shelves tab
    pub shelf_count: usize,
    pub shelf_front_recess_mm: f32,
    pub shelf_mat_id: Option<MaterialId>,
    pub shelf_edge_id: Option<EdgeId>,

    // Doors tab
    pub door_count: usize,
    pub door_style: WizardDoorStyle,
    pub door_gap_mm: f32,
    pub door_mat_id: Option<MaterialId>,
    pub door_edge_id: Option<EdgeId>,

    // Drawers tab
    pub drawer_count: usize,
    pub drawer_slide_preset: SlidePreset,
    pub drawer_slide_clearance_mm: f32,
    pub drawer_facade_gap_mm: f32,
    pub drawer_overlay_facade: bool,
    pub drawer_box_mat_id: Option<MaterialId>,
    pub drawer_bottom_mat_id: Option<MaterialId>,
    pub drawer_facade_mat_id: Option<MaterialId>,
    pub drawer_box_edge_id: Option<EdgeId>,
    pub drawer_facade_edge_id: Option<EdgeId>,
}

impl Default for AssemblyWizardState {
    fn default() -> Self {
        Self {
            open: false,
            tab: WizardTab::Carcass,
            open_min: [18.0, 3.0, 118.0],
            open_max: [782.0, 550.0, 1982.0],
            carcass_thick_mm: 18.0,
            show_manual_opening: false,

            carcass_name: String::new(),
            carcass_w: 800.0,
            carcass_h: 2000.0,
            carcass_d: 550.0,
            carcass_plinth: 100.0,
            carcass_origin: [0.0, 0.0, 0.0],
            carcass_include_back: true,
            carcass_mat_id: None,
            carcass_back_mat_id: None,
            carcass_edge_id: None,

            shelf_count: 3,
            shelf_front_recess_mm: 15.0,
            shelf_mat_id: None,
            shelf_edge_id: None,

            door_count: 2,
            door_style: WizardDoorStyle::Overlay,
            door_gap_mm: 3.0,
            door_mat_id: None,
            door_edge_id: None,

            drawer_count: 3,
            drawer_slide_preset: SlidePreset::BallBearing127,
            drawer_slide_clearance_mm: 12.7,
            drawer_facade_gap_mm: 3.0,
            drawer_overlay_facade: true,
            drawer_box_mat_id: None,
            drawer_bottom_mat_id: None,
            drawer_facade_mat_id: None,
            drawer_box_edge_id: None,
            drawer_facade_edge_id: None,
        }
    }
}

impl AssemblyWizardState {
    /// Opens the Assembly Wizard and smartly pre-fills materials, edges, and opening bounds
    /// from the current project and selection.
    pub fn open_for_project(
        &mut self,
        project: &Project,
        selected_ids: &[PartId],
        active_mat: MaterialId,
        lang: AppLanguage,
    ) {
        self.open = true;
        if self.carcass_name.trim().is_empty() {
            self.carcass_name = lang.t("wizard.default_carcass_name").to_string();
        }

        let default_mat = project
            .materials
            .iter()
            .find(|m| m.id == active_mat)
            .or_else(|| project.materials.first())
            .map(|m| m.id);
        let thin_mat = project
            .materials
            .iter()
            .find(|m| m.thickness_mm <= 4.5)
            .map(|m| m.id)
            .or(default_mat);
        let facade_mat = project
            .materials
            .iter()
            .find(|m| Some(m.id) != default_mat && m.thickness_mm > 6.5)
            .map(|m| m.id)
            .or(default_mat);

        let thin_edge = project
            .edge_bandings
            .iter()
            .min_by(|a, b| {
                a.thickness_mm
                    .partial_cmp(&b.thickness_mm)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|e| e.id);
        let thick_edge = project
            .edge_bandings
            .iter()
            .max_by(|a, b| {
                a.thickness_mm
                    .partial_cmp(&b.thickness_mm)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|e| e.id);

        let ensure_mat = |slot: &mut Option<MaterialId>, fallback: Option<MaterialId>| {
            let valid = slot
                .map(|id| project.materials.iter().any(|m| m.id == id))
                .unwrap_or(false);
            if !valid {
                *slot = fallback;
            }
        };
        let ensure_edge = |slot: &mut Option<EdgeId>, fallback: Option<EdgeId>| {
            let valid = slot
                .map(|id| project.edge_bandings.iter().any(|e| e.id == id))
                .unwrap_or(false);
            if !valid {
                *slot = fallback;
            }
        };

        ensure_mat(&mut self.carcass_mat_id, default_mat);
        ensure_mat(&mut self.carcass_back_mat_id, thin_mat);
        ensure_edge(&mut self.carcass_edge_id, thin_edge);

        ensure_mat(&mut self.shelf_mat_id, default_mat);
        ensure_edge(&mut self.shelf_edge_id, thin_edge);

        ensure_mat(&mut self.door_mat_id, facade_mat);
        ensure_edge(&mut self.door_edge_id, thick_edge);

        ensure_mat(&mut self.drawer_box_mat_id, default_mat);
        ensure_mat(&mut self.drawer_bottom_mat_id, thin_mat);
        ensure_mat(&mut self.drawer_facade_mat_id, facade_mat);
        ensure_edge(&mut self.drawer_box_edge_id, thin_edge);
        ensure_edge(&mut self.drawer_facade_edge_id, thick_edge);

        if project.parts.is_empty() {
            self.tab = WizardTab::Carcass;
            self.carcass_origin = [0.0, 0.0, 0.0];
        } else {
            // Place a new carcass cleanly next to existing parts by default
            let mut max_x = 0.0_f32;
            for p in &project.parts {
                if p.visible {
                    let t = project.get_material_thickness(p.material_id);
                    let (_, pmax) = p.world_aabb(t);
                    max_x = max_x.max(pmax.x);
                }
            }
            self.carcass_origin = [(max_x + 50.0).round(), 0.0, 0.0];
            self.refresh_opening_from_selection(project, selected_ids);
        }
    }

    pub fn refresh_opening_from_selection(&mut self, project: &Project, selected_ids: &[PartId]) {
        if let Some((mn, mx, t)) = detect_opening_from_parts(project, selected_ids) {
            self.open_min = [mn.x.round(), mn.y.round(), mn.z.round()];
            self.open_max = [mx.x.round(), mx.y.round(), mx.z.round()];
            self.carcass_thick_mm = t;
        }
    }
}

fn material_combo(
    ui: &mut egui::Ui,
    id_salt: &str,
    project: &Project,
    selected: &mut Option<MaterialId>,
    mm_suffix: &str,
    none_label: &str,
) {
    let cur_text = selected
        .and_then(|id| project.get_material(id))
        .map(|m| format!("{} ({:.0}{})", m.name, m.thickness_mm, mm_suffix))
        .unwrap_or_else(|| none_label.to_string());
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(cur_text)
        .width(230.0)
        .show_ui(ui, |ui| {
            for m in &project.materials {
                let lbl = format!("{} ({:.0}{})", m.name, m.thickness_mm, mm_suffix);
                ui.selectable_value(selected, Some(m.id), lbl);
            }
        });
}

fn edge_combo(
    ui: &mut egui::Ui,
    id_salt: &str,
    project: &Project,
    selected: &mut Option<EdgeId>,
    mm_suffix: &str,
    none_label: &str,
) {
    let cur_text = selected
        .and_then(|id| project.edge_bandings.iter().find(|e| e.id == id))
        .map(|e| format!("{} {:.1}{}", e.name, e.thickness_mm, mm_suffix))
        .unwrap_or_else(|| none_label.to_string());
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(cur_text)
        .width(230.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, none_label);
            for e in &project.edge_bandings {
                let lbl = format!("{} {:.1}{}", e.name, e.thickness_mm, mm_suffix);
                ui.selectable_value(selected, Some(e.id), lbl);
            }
        });
}

/// Renders the Assembly Wizard modal window and applies the selected parametric builder
/// directly to the active project (with full Undo support and live selection).
#[allow(clippy::too_many_arguments)]
pub fn render_assembly_wizard_modal(
    ctx: &egui::Context,
    state: &mut AssemblyWizardState,
    project: &mut Project,
    selected_part: &mut Option<PartId>,
    viewport_ctrl: &mut QuadViewportController,
    lang: AppLanguage,
    status_msg: &mut String,
    mut on_before_mutate: impl FnMut(&Project),
) {
    if !state.open {
        return;
    }

    let mm = lang.t(" mm");
    let none_lbl = lang.t("No edge");
    let selected_ids: Vec<PartId> = if !viewport_ctrl.selected_parts.is_empty() {
        viewport_ctrl.selected_parts.clone()
    } else if let Some(pid) = *selected_part {
        vec![pid]
    } else {
        Vec::new()
    };

    let mut open = state.open;
    let mut close_modal = false;
    let mut created_ids: Vec<PartId> = Vec::new();
    let mut fit_view_after = false;

    egui::Window::new(lang.t("wizard.window_title"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_width(450.0);

            // 1. 4 clean tabs across the top
            ui.horizontal(|ui| {
                for (tab_val, key) in [
                    (WizardTab::Carcass, "wizard.tab_carcass"),
                    (WizardTab::Shelves, "wizard.tab_shelves"),
                    (WizardTab::Doors, "wizard.tab_doors"),
                    (WizardTab::Drawers, "wizard.tab_drawers"),
                ] {
                    let is_sel = state.tab == tab_val;
                    if ui
                        .selectable_label(is_sel, RichText::new(lang.t(key)).size(13.0).strong())
                        .clicked()
                    {
                        state.tab = tab_val;
                    }
                }
            });
            ui.separator();
            ui.add_space(4.0);

            // Shared opening banner for Shelves / Doors / Drawers
            if state.tab != WizardTab::Carcass {
                let ow = (state.open_max[0] - state.open_min[0]).max(0.0);
                let od = (state.open_max[1] - state.open_min[1]).max(0.0);
                let oh = (state.open_max[2] - state.open_min[2]).max(0.0);
                let is_dark = ui.visuals().dark_mode;
                let banner_bg = if is_dark {
                    Color32::from_rgb(30, 38, 50)
                } else {
                    Color32::from_rgb(236, 242, 250)
                };

                egui::Frame::NONE
                    .fill(banner_bg)
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{}: {:.0} × {:.0} × {:.0}{}",
                                    lang.t("wizard.opening_label"),
                                    ow,
                                    oh,
                                    od,
                                    mm
                                ))
                                .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button(lang.t("wizard.from_selection_btn"))
                                        .on_hover_text(lang.t("wizard.from_selection_tip"))
                                        .clicked()
                                    {
                                        state.refresh_opening_from_selection(project, &selected_ids);
                                    }
                                    if ui
                                        .selectable_label(state.show_manual_opening, "⚙")
                                        .on_hover_text(lang.t("wizard.manual_coords_tip"))
                                        .clicked()
                                    {
                                        state.show_manual_opening = !state.show_manual_opening;
                                    }
                                },
                            );
                        });

                        if state.show_manual_opening {
                            ui.add_space(4.0);
                            egui::Grid::new("wizard_opening_grid")
                                .num_columns(4)
                                .spacing([8.0, 4.0])
                                .show(ui, |ui| {
                                    ui.label("Min X / Y / Z:");
                                    for val in &mut state.open_min {
                                        ui.add(
                                            egui::DragValue::new(val)
                                                .speed(1.0)
                                                .suffix(mm),
                                        );
                                    }
                                    ui.end_row();
                                    ui.label("Max X / Y / Z:");
                                    for val in &mut state.open_max {
                                        ui.add(
                                            egui::DragValue::new(val)
                                                .speed(1.0)
                                                .suffix(mm),
                                        );
                                    }
                                    ui.end_row();
                                });
                        }
                    });
                ui.add_space(8.0);
            }

            // 2. Tab-specific parameters
            match state.tab {
                WizardTab::Carcass => {
                    egui::Grid::new("wizard_carcass_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(lang.t("wizard.group_name"));
                            ui.add(
                                egui::TextEdit::singleline(&mut state.carcass_name)
                                    .desired_width(230.0),
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.width_mm"));
                            ui.add(
                                egui::DragValue::new(&mut state.carcass_w)
                                    .speed(5.0)
                                    .range(150.0..=4000.0)
                                    .suffix(mm),
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.height_mm"));
                            ui.add(
                                egui::DragValue::new(&mut state.carcass_h)
                                    .speed(5.0)
                                    .range(200.0..=3500.0)
                                    .suffix(mm),
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.depth_mm"));
                            ui.add(
                                egui::DragValue::new(&mut state.carcass_d)
                                    .speed(5.0)
                                    .range(120.0..=1500.0)
                                    .suffix(mm),
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.plinth_mm"));
                            ui.add(
                                egui::DragValue::new(&mut state.carcass_plinth)
                                    .speed(2.0)
                                    .range(0.0..=300.0)
                                    .suffix(mm),
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.back_panel"));
                            ui.checkbox(
                                &mut state.carcass_include_back,
                                lang.t("wizard.include_back_hdf"),
                            );
                            ui.end_row();

                            ui.label(lang.t("Material:"));
                            material_combo(
                                ui,
                                "wiz_carcass_mat",
                                project,
                                &mut state.carcass_mat_id,
                                mm,
                                none_lbl,
                            );
                            ui.end_row();

                            if state.carcass_include_back {
                                ui.label(lang.t("wizard.back_material"));
                                material_combo(
                                    ui,
                                    "wiz_carcass_back_mat",
                                    project,
                                    &mut state.carcass_back_mat_id,
                                    mm,
                                    none_lbl,
                                );
                                ui.end_row();
                            }

                            ui.label(lang.t("wizard.front_edge"));
                            edge_combo(
                                ui,
                                "wiz_carcass_edge",
                                project,
                                &mut state.carcass_edge_id,
                                mm,
                                none_lbl,
                            );
                            ui.end_row();
                        });
                }
                WizardTab::Shelves => {
                    egui::Grid::new("wizard_shelves_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(lang.t("wizard.count"));
                            ui.add(egui::DragValue::new(&mut state.shelf_count).range(1..=20));
                            ui.end_row();

                            ui.label(lang.t("wizard.front_recess"));
                            ui.add(
                                egui::DragValue::new(&mut state.shelf_front_recess_mm)
                                    .speed(1.0)
                                    .range(0.0..=100.0)
                                    .suffix(mm),
                            );
                            ui.end_row();

                            ui.label(lang.t("Material:"));
                            material_combo(
                                ui,
                                "wiz_shelf_mat",
                                project,
                                &mut state.shelf_mat_id,
                                mm,
                                none_lbl,
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.front_edge"));
                            edge_combo(
                                ui,
                                "wiz_shelf_edge",
                                project,
                                &mut state.shelf_edge_id,
                                mm,
                                none_lbl,
                            );
                            ui.end_row();
                        });
                }
                WizardTab::Doors => {
                    egui::Grid::new("wizard_doors_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(lang.t("wizard.door_count"));
                            ui.horizontal(|ui| {
                                for n in 1..=4 {
                                    ui.selectable_value(&mut state.door_count, n, format!("{}", n));
                                }
                            });
                            ui.end_row();

                            ui.label(lang.t("wizard.door_style"));
                            ui.horizontal(|ui| {
                                ui.selectable_value(
                                    &mut state.door_style,
                                    WizardDoorStyle::Overlay,
                                    lang.t("wizard.style_overlay"),
                                );
                                ui.selectable_value(
                                    &mut state.door_style,
                                    WizardDoorStyle::HalfOverlay,
                                    lang.t("wizard.style_half_overlay"),
                                );
                                ui.selectable_value(
                                    &mut state.door_style,
                                    WizardDoorStyle::Inset,
                                    lang.t("wizard.style_inset"),
                                );
                            });
                            ui.end_row();

                            ui.label(lang.t("wizard.door_gap"));
                            ui.add(
                                egui::DragValue::new(&mut state.door_gap_mm)
                                    .speed(0.5)
                                    .range(1.0..=8.0)
                                    .suffix(mm),
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.facade_material"));
                            material_combo(
                                ui,
                                "wiz_door_mat",
                                project,
                                &mut state.door_mat_id,
                                mm,
                                none_lbl,
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.facade_edge"));
                            edge_combo(
                                ui,
                                "wiz_door_edge",
                                project,
                                &mut state.door_edge_id,
                                mm,
                                none_lbl,
                            );
                            ui.end_row();
                        });
                }
                WizardTab::Drawers => {
                    egui::Grid::new("wizard_drawers_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(lang.t("wizard.count"));
                            ui.add(egui::DragValue::new(&mut state.drawer_count).range(1..=12));
                            ui.end_row();

                            ui.label(lang.t("wizard.slide_type"));
                            ui.horizontal(|ui| {
                                if ui
                                    .selectable_label(
                                        state.drawer_slide_preset == SlidePreset::BallBearing127,
                                        "12.7",
                                    )
                                    .on_hover_text(lang.t("wizard.slide_ball_tip"))
                                    .clicked()
                                {
                                    state.drawer_slide_preset = SlidePreset::BallBearing127;
                                    state.drawer_slide_clearance_mm = 12.7;
                                }
                                if ui
                                    .selectable_label(
                                        state.drawer_slide_preset == SlidePreset::Undermount130,
                                        "13.0",
                                    )
                                    .on_hover_text(lang.t("wizard.slide_undermount_tip"))
                                    .clicked()
                                {
                                    state.drawer_slide_preset = SlidePreset::Undermount130;
                                    state.drawer_slide_clearance_mm = 13.0;
                                }
                                let dv = ui.add(
                                    egui::DragValue::new(&mut state.drawer_slide_clearance_mm)
                                        .speed(0.1)
                                        .range(0.0..=25.0)
                                        .suffix(mm),
                                );
                                if dv.changed() {
                                    state.drawer_slide_preset = SlidePreset::Custom;
                                }
                            });
                            ui.end_row();

                            ui.label(lang.t("wizard.door_style"));
                            ui.horizontal(|ui| {
                                ui.selectable_value(
                                    &mut state.drawer_overlay_facade,
                                    true,
                                    lang.t("wizard.style_overlay"),
                                );
                                ui.selectable_value(
                                    &mut state.drawer_overlay_facade,
                                    false,
                                    lang.t("wizard.style_inset"),
                                );
                            });
                            ui.end_row();

                            ui.label(lang.t("wizard.door_gap"));
                            ui.add(
                                egui::DragValue::new(&mut state.drawer_facade_gap_mm)
                                    .speed(0.5)
                                    .range(1.0..=8.0)
                                    .suffix(mm),
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.box_material"));
                            material_combo(
                                ui,
                                "wiz_drw_box_mat",
                                project,
                                &mut state.drawer_box_mat_id,
                                mm,
                                none_lbl,
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.bottom_material"));
                            material_combo(
                                ui,
                                "wiz_drw_bot_mat",
                                project,
                                &mut state.drawer_bottom_mat_id,
                                mm,
                                none_lbl,
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.facade_material"));
                            material_combo(
                                ui,
                                "wiz_drw_fac_mat",
                                project,
                                &mut state.drawer_facade_mat_id,
                                mm,
                                none_lbl,
                            );
                            ui.end_row();

                            ui.label(lang.t("wizard.facade_edge"));
                            edge_combo(
                                ui,
                                "wiz_drw_fac_edge",
                                project,
                                &mut state.drawer_facade_edge_id,
                                mm,
                                none_lbl,
                            );
                            ui.end_row();
                        });
                }
            }

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(6.0);

            // 3. Action buttons
            ui.horizontal(|ui| {
                let create_btn = egui::Button::new(
                    RichText::new(lang.t("wizard.create_btn"))
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(Color32::from_rgb(37, 99, 235))
                .min_size(egui::vec2(140.0, 30.0));

                if ui.add(create_btn).clicked() {
                    let was_empty = project.parts.is_empty();
                    let fallback_mat = project.materials.first().map(|m| m.id).unwrap_or(1);
                    on_before_mutate(project);

                    match state.tab {
                        WizardTab::Carcass => {
                            let mat_id = state.carcass_mat_id.unwrap_or(fallback_mat);
                            let name = if state.carcass_name.trim().is_empty() {
                                lang.t("wizard.default_carcass_name").to_string()
                            } else {
                                state.carcass_name.trim().to_string()
                            };
                            let (_gid, ids, inner_min, inner_max) = build_carcass(
                                project,
                                &CarcassParams {
                                    width_mm: state.carcass_w,
                                    height_mm: state.carcass_h,
                                    depth_mm: state.carcass_d,
                                    origin_mm: Vec3::from(state.carcass_origin),
                                    plinth_height_mm: state.carcass_plinth,
                                    material_id: mat_id,
                                    back_material_id: state.carcass_back_mat_id,
                                    front_edge_id: state.carcass_edge_id,
                                    group_name: name,
                                    include_back: state.carcass_include_back,
                                },
                            );
                            state.open_min = [inner_min.x, inner_min.y, inner_min.z];
                            state.open_max = [inner_max.x, inner_max.y, inner_max.z];
                            state.carcass_thick_mm = project.get_material_thickness(mat_id);
                            created_ids = ids;
                            fit_view_after = was_empty;
                        }
                        WizardTab::Shelves => {
                            let mat_id = state.shelf_mat_id.unwrap_or(fallback_mat);
                            let gid = selected_ids
                                .first()
                                .and_then(|id| project.parts.iter().find(|p| p.id == *id))
                                .and_then(|p| p.group_id);
                            created_ids = fill_opening_shelves(
                                project,
                                Vec3::from(state.open_min),
                                Vec3::from(state.open_max),
                                state.shelf_count,
                                mat_id,
                                gid,
                                state.shelf_edge_id,
                                state.shelf_front_recess_mm,
                                lang.t("wizard.default_shelf_name"),
                            );
                        }
                        WizardTab::Doors => {
                            let mat_id = state.door_mat_id.unwrap_or(fallback_mat);
                            let gid = selected_ids
                                .first()
                                .and_then(|id| project.parts.iter().find(|p| p.id == *id))
                                .and_then(|p| p.group_id);
                            let t = state.carcass_thick_mm.max(0.0);
                            let (min_x, max_x, min_z, max_z, style) = match state.door_style {
                                WizardDoorStyle::Overlay => (
                                    state.open_min[0] - t,
                                    state.open_max[0] + t,
                                    state.open_min[2] - t,
                                    state.open_max[2] + t,
                                    DoorStyle::Overlay,
                                ),
                                WizardDoorStyle::HalfOverlay => (
                                    state.open_min[0] - t * 0.5,
                                    state.open_max[0] + t * 0.5,
                                    state.open_min[2] - t,
                                    state.open_max[2] + t,
                                    DoorStyle::Overlay,
                                ),
                                WizardDoorStyle::Inset => (
                                    state.open_min[0],
                                    state.open_max[0],
                                    state.open_min[2],
                                    state.open_max[2],
                                    DoorStyle::Inset,
                                ),
                            };
                            created_ids = add_doors_to_opening(
                                project,
                                min_x,
                                max_x,
                                min_z,
                                max_z,
                                state.open_max[1],
                                state.door_count,
                                style,
                                state.door_gap_mm,
                                mat_id,
                                gid,
                                state.door_edge_id,
                                lang.t("wizard.default_door_name"),
                            );
                        }
                        WizardTab::Drawers => {
                            let box_mat = state.drawer_box_mat_id.unwrap_or(fallback_mat);
                            let bot_mat = state.drawer_bottom_mat_id.unwrap_or(box_mat);
                            let fac_mat = state.drawer_facade_mat_id.unwrap_or(box_mat);
                            let gid = selected_ids
                                .first()
                                .and_then(|id| project.parts.iter().find(|p| p.id == *id))
                                .and_then(|p| p.group_id);
                            created_ids = add_drawers_to_opening(
                                project,
                                Vec3::from(state.open_min),
                                Vec3::from(state.open_max),
                                state.drawer_count,
                                state.drawer_slide_clearance_mm,
                                state.drawer_facade_gap_mm,
                                box_mat,
                                bot_mat,
                                fac_mat,
                                gid,
                                state.drawer_box_edge_id,
                                state.drawer_facade_edge_id,
                                state.drawer_overlay_facade,
                                state.carcass_thick_mm,
                            );
                        }
                    }

                    close_modal = true;
                }

                ui.add_space(6.0);
                if ui.button(lang.t("Cancel")).clicked() {
                    close_modal = true;
                }
            });
        });

    state.open = open && !close_modal;

    if !created_ids.is_empty() {
        *selected_part = Some(created_ids[0]);
        viewport_ctrl.selected_parts = created_ids.clone();
        if fit_view_after {
            viewport_ctrl.fit_all_to_window(project);
        }
        let count_str = created_ids.len().to_string();
        *status_msg = lang.tf("wizard.created_status", &[&count_str]);
    }
}
