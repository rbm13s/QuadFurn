#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use crate::analysis::analyze_project;
use crate::model::{
    EdgeId, GroupId, MaterialId, PartBlock, PartEdges, PartGroup, PartId, PartOrientation, Project,
};
use glam::{Vec2, Vec3};
use image::{ImageFormat, Rgb, RgbImage};
use std::io::Cursor;

/// Parameters for building a standard rectangular furniture carcass (sides, bottom, top, optional plinth & HDF back).
#[derive(Clone, Debug)]
pub struct CarcassParams {
    pub width_mm: f32,
    pub height_mm: f32,
    pub depth_mm: f32,
    pub origin_mm: Vec3,
    pub plinth_height_mm: f32,
    pub material_id: MaterialId,
    pub back_material_id: Option<MaterialId>,
    pub front_edge_id: Option<EdgeId>,
    pub group_name: String,
    pub include_back: bool,
}

/// Builds a flush, collision-free furniture carcass (left/right sides, inset bottom & top,
/// optional plinth strip, and optional thin HDF back wall at Y = origin.y).
/// Returns `(group_id, created_part_ids, inner_opening_min, inner_opening_max)`.
pub fn build_carcass(
    project: &mut Project,
    params: &CarcassParams,
) -> (GroupId, Vec<PartId>, Vec3, Vec3) {
    let thick = project.get_material_thickness(params.material_id);
    let back_thick = if params.include_back {
        params
            .back_material_id
            .map(|id| project.get_material_thickness(id))
            .unwrap_or(3.0)
    } else {
        0.0
    };

    let gid = project.alloc_id();
    project.groups.push(PartGroup {
        id: gid,
        name: params.group_name.clone(),
        visible: true,
        locked: false,
        expanded: true,
    });

    let ox = params.origin_mm.x;
    let oy = params.origin_mm.y;
    let oz = params.origin_mm.z;
    let w = params.width_mm.max(thick * 2.0 + 40.0);
    let h = params.height_mm.max(thick * 2.0 + 40.0);
    let d = params.depth_mm.max(60.0);
    let plinth = params.plinth_height_mm.clamp(0.0, (h - thick * 2.0 - 40.0).max(0.0));

    let body_y = oy + back_thick;
    let body_d = (d - back_thick).max(40.0);
    let inner_w = (w - thick * 2.0).max(20.0);

    let mut created = Vec::new();

    // 1. Left side panel
    let id_left = project.alloc_id();
    project.parts.push(PartBlock {
        id: id_left,
        name: "Left Side".to_string(),
        group_id: Some(gid),
        material_id: params.material_id,
        orientation: PartOrientation::VerticalYZ,
        position_mm: Vec3::new(ox, body_y, oz),
        length_mm: h,
        width_mm: body_d,
        yaw_deg: 0.0,
        grain_fixed: true,
        grain_along_width: false,
        edges: PartEdges {
            l1: params.front_edge_id,
            l2: None,
            w1: params.front_edge_id,
            w2: params.front_edge_id,
        },
        visible: true,
        locked: false,
        is_facade: false,
        drill_holes: Vec::new(),
    });
    created.push(id_left);

    // 2. Right side panel
    let id_right = project.alloc_id();
    project.parts.push(PartBlock {
        id: id_right,
        name: "Right Side".to_string(),
        group_id: Some(gid),
        material_id: params.material_id,
        orientation: PartOrientation::VerticalYZ,
        position_mm: Vec3::new(ox + w - thick, body_y, oz),
        length_mm: h,
        width_mm: body_d,
        yaw_deg: 0.0,
        grain_fixed: true,
        grain_along_width: false,
        edges: PartEdges {
            l1: params.front_edge_id,
            l2: None,
            w1: params.front_edge_id,
            w2: params.front_edge_id,
        },
        visible: true,
        locked: false,
        is_facade: false,
        drill_holes: Vec::new(),
    });
    created.push(id_right);

    // 3. Bottom panel (inset between sides at Z = oz + plinth)
    let id_bottom = project.alloc_id();
    project.parts.push(PartBlock {
        id: id_bottom,
        name: "Bottom".to_string(),
        group_id: Some(gid),
        material_id: params.material_id,
        orientation: PartOrientation::HorizontalXY,
        position_mm: Vec3::new(ox + thick, body_y, oz + plinth),
        length_mm: inner_w,
        width_mm: body_d,
        yaw_deg: 0.0,
        grain_fixed: true,
        grain_along_width: false,
        edges: PartEdges {
            l1: params.front_edge_id,
            l2: None,
            w1: None,
            w2: None,
        },
        visible: true,
        locked: false,
        is_facade: false,
        drill_holes: Vec::new(),
    });
    created.push(id_bottom);

    // 4. Top panel (inset between sides at Z = oz + h - thick)
    let id_top = project.alloc_id();
    project.parts.push(PartBlock {
        id: id_top,
        name: "Top".to_string(),
        group_id: Some(gid),
        material_id: params.material_id,
        orientation: PartOrientation::HorizontalXY,
        position_mm: Vec3::new(ox + thick, body_y, oz + h - thick),
        length_mm: inner_w,
        width_mm: body_d,
        yaw_deg: 0.0,
        grain_fixed: true,
        grain_along_width: false,
        edges: PartEdges {
            l1: params.front_edge_id,
            l2: None,
            w1: None,
            w2: None,
        },
        visible: true,
        locked: false,
        is_facade: false,
        drill_holes: Vec::new(),
    });
    created.push(id_top);

    // 5. Optional recessed plinth strip (between sides, beneath bottom panel)
    if plinth >= 20.0 {
        let id_plinth = project.alloc_id();
        let plinth_y = (body_y + body_d - thick - 20.0).max(body_y);
        project.parts.push(PartBlock {
            id: id_plinth,
            name: "Plinth".to_string(),
            group_id: Some(gid),
            material_id: params.material_id,
            orientation: PartOrientation::FrontalXZ,
            position_mm: Vec3::new(ox + thick, plinth_y, oz),
            length_mm: plinth,
            width_mm: inner_w,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges {
                l1: params.front_edge_id,
                l2: None,
                w1: None,
                w2: None,
            },
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });
        created.push(id_plinth);
    }

    // 6. Optional HDF back panel at Y = oy
    if params.include_back {
        if let Some(back_mat_id) = params.back_material_id {
            let id_back = project.alloc_id();
            project.parts.push(PartBlock {
                id: id_back,
                name: "Back Panel".to_string(),
                group_id: Some(gid),
                material_id: back_mat_id,
                orientation: PartOrientation::FrontalXZ,
                position_mm: Vec3::new(ox, oy, oz),
                length_mm: h,
                width_mm: w,
                yaw_deg: 0.0,
                grain_fixed: false,
                grain_along_width: false,
                edges: PartEdges::default(),
                visible: true,
                locked: false,
                is_facade: false,
                drill_holes: Vec::new(),
            });
            created.push(id_back);
        }
    }

    let inner_min = Vec3::new(ox + thick, body_y, oz + plinth + thick);
    let inner_max = Vec3::new(ox + w - thick, body_y + body_d, oz + h - thick);
    (gid, created, inner_min, inner_max)
}

/// Inserts `count` equally spaced horizontal shelves inside the clear opening `[min..max]`.
#[allow(clippy::too_many_arguments)]
pub fn fill_opening_shelves(
    project: &mut Project,
    opening_min: Vec3,
    opening_max: Vec3,
    count: usize,
    material_id: MaterialId,
    group_id: Option<GroupId>,
    front_edge_id: Option<EdgeId>,
    front_recess_mm: f32,
    name_prefix: &str,
) -> Vec<PartId> {
    if count == 0 {
        return Vec::new();
    }
    let thick = project.get_material_thickness(material_id);
    let avail_h = (opening_max.z - opening_min.z).max(1.0);
    let shelf_w = (opening_max.x - opening_min.x).max(20.0);
    let shelf_d = (opening_max.y - opening_min.y - front_recess_mm).max(30.0);

    let total_boards_h = thick * (count as f32);
    let gap = ((avail_h - total_boards_h) / ((count + 1) as f32)).max(1.0);

    let mut ids = Vec::with_capacity(count);
    for i in 0..count {
        let z = opening_min.z + gap * ((i + 1) as f32) + thick * (i as f32);
        let id = project.alloc_id();
        project.parts.push(PartBlock {
            id,
            name: format!("{} {}", name_prefix, i + 1),
            group_id,
            material_id,
            orientation: PartOrientation::HorizontalXY,
            position_mm: Vec3::new(opening_min.x, opening_min.y, z),
            length_mm: shelf_w,
            width_mm: shelf_d,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges {
                l1: front_edge_id,
                l2: None,
                w1: None,
                w2: None,
            },
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });
        ids.push(id);
    }
    ids
}

/// Mounting style for doors generated by `add_doors_to_opening`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorStyle {
    /// Overlay doors sit in front of the carcass perimeter (`Y = front_y`).
    Overlay,
    /// Inset doors sit flush inside the opening (`Y = front_y - door_thick`).
    Inset,
}

/// Generates 1 or 2 doors (`is_facade = true`, 4-side edge banding) for a rectangular opening.
#[allow(clippy::too_many_arguments)]
pub fn add_doors_to_opening(
    project: &mut Project,
    min_x: f32,
    max_x: f32,
    min_z: f32,
    max_z: f32,
    front_y: f32,
    door_count: usize,
    style: DoorStyle,
    gap_mm: f32,
    material_id: MaterialId,
    group_id: Option<GroupId>,
    edge_id: Option<EdgeId>,
    name_prefix: &str,
) -> Vec<PartId> {
    let count = door_count.clamp(1, 4);
    let thick = project.get_material_thickness(material_id);
    let gap = gap_mm.clamp(0.5, 10.0);

    let total_w = (max_x - min_x).max(40.0);
    let total_h = (max_z - min_z).max(40.0);
    let door_h = (total_h - gap * 2.0).max(20.0);
    let door_w = ((total_w - gap * ((count + 1) as f32)) / (count as f32)).max(20.0);

    let door_y = match style {
        DoorStyle::Overlay => front_y,
        DoorStyle::Inset => front_y - thick,
    };

    let mut ids = Vec::with_capacity(count);
    for i in 0..count {
        let x = min_x + gap * ((i + 1) as f32) + door_w * (i as f32);
        let id = project.alloc_id();
        let label = if count == 1 {
            name_prefix.to_string()
        } else if count == 2 {
            format!("{} {}", name_prefix, if i == 0 { "L" } else { "R" })
        } else {
            format!("{} {}", name_prefix, i + 1)
        };
        project.parts.push(PartBlock {
            id,
            name: label,
            group_id,
            material_id,
            orientation: PartOrientation::FrontalXZ,
            position_mm: Vec3::new(x, door_y, min_z + gap),
            length_mm: door_h,
            width_mm: door_w,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges {
                l1: edge_id,
                l2: edge_id,
                w1: edge_id,
                w2: edge_id,
            },
            visible: true,
            locked: false,
            is_facade: true,
            drill_holes: Vec::new(),
        });
        ids.push(id);
    }
    ids
}

/// Generates `count` complete drawer assemblies (left/right/front/back inner box walls,
/// HDF bottom, and overlay/inset front facade with `is_facade = true`) inside an opening.
#[allow(clippy::too_many_arguments)]
pub fn add_drawers_to_opening(
    project: &mut Project,
    opening_min: Vec3,
    opening_max: Vec3,
    count: usize,
    slide_clearance_mm: f32,
    facade_gap_mm: f32,
    box_material_id: MaterialId,
    bottom_material_id: MaterialId,
    facade_material_id: MaterialId,
    group_id: Option<GroupId>,
    box_edge_id: Option<EdgeId>,
    facade_edge_id: Option<EdgeId>,
    overlay_facade: bool,
    carcass_thickness_mm: f32,
) -> Vec<PartId> {
    if count == 0 {
        return Vec::new();
    }
    let box_t = project.get_material_thickness(box_material_id);
    let bot_t = project.get_material_thickness(bottom_material_id);
    let fac_t = project.get_material_thickness(facade_material_id);

    let clear_side = slide_clearance_mm.clamp(0.0, 25.0);
    let fgap = facade_gap_mm.clamp(1.0, 8.0);

    let open_w = (opening_max.x - opening_min.x).max(100.0);
    let open_d = (opening_max.y - opening_min.y).max(60.0);
    let open_h = (opening_max.z - opening_min.z).max(80.0);

    // Drawer box dimensions (clamped safely so boxes never protrude past back wall or collide vertically)
    let box_outer_w = (open_w - clear_side * 2.0).max(60.0);
    let box_inner_w = (box_outer_w - box_t * 2.0).max(20.0);
    let front_clearance = if overlay_facade { 2.0 } else { fac_t + 2.0 };
    let max_box_d = (open_d - front_clearance - 4.0).max(30.0);
    let box_d = (open_d - front_clearance - 20.0).clamp(30.0, max_box_d);
    let box_y0 = (opening_max.y - box_d - front_clearance).max(opening_min.y + 1.0);
    let box_x0 = opening_min.x + clear_side;

    let slot_h = open_h / (count as f32);
    let bottom_gap = (slot_h * 0.12).clamp(4.0, 12.0);
    let max_box_h = (slot_h - bottom_gap - bot_t - 6.0).max(20.0);
    let box_h = (slot_h - 32.0).clamp(20.0, 220.0).min(max_box_h);

    // Facade dimensions
    let (fac_x0, fac_w, fac_y, fac_z_start, fac_total_h) = if overlay_facade {
        let ov = (carcass_thickness_mm - fgap).max(0.0);
        (
            opening_min.x - ov,
            open_w + ov * 2.0,
            opening_max.y,
            opening_min.z - ov,
            open_h + ov * 2.0,
        )
    } else {
        (
            opening_min.x + fgap,
            (open_w - fgap * 2.0).max(40.0),
            opening_max.y - fac_t,
            opening_min.z + fgap,
            (open_h - fgap * 2.0).max(40.0),
        )
    };
    let fac_h = ((fac_total_h - fgap * ((count - 1) as f32)) / (count as f32)).max(40.0);

    let mut created = Vec::with_capacity(count * 6);
    for i in 0..count {
        let n = i + 1;
        let z_base = opening_min.z + slot_h * (i as f32) + bottom_gap;

        // 1. Drawer bottom (HDF)
        let id_bot = project.alloc_id();
        project.parts.push(PartBlock {
            id: id_bot,
            name: format!("Drawer {} Bottom", n),
            group_id,
            material_id: bottom_material_id,
            orientation: PartOrientation::HorizontalXY,
            position_mm: Vec3::new(box_x0, box_y0, z_base),
            length_mm: box_outer_w,
            width_mm: box_d,
            yaw_deg: 0.0,
            grain_fixed: false,
            grain_along_width: false,
            edges: PartEdges::default(),
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });
        created.push(id_bot);

        let wall_z = z_base + bot_t;
        // 2. Left wall
        let id_lw = project.alloc_id();
        project.parts.push(PartBlock {
            id: id_lw,
            name: format!("Drawer {} Left", n),
            group_id,
            material_id: box_material_id,
            orientation: PartOrientation::VerticalYZ,
            position_mm: Vec3::new(box_x0, box_y0, wall_z),
            length_mm: box_h,
            width_mm: box_d,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges { l1: None, l2: None, w1: None, w2: box_edge_id },
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });
        created.push(id_lw);

        // 3. Right wall
        let id_rw = project.alloc_id();
        project.parts.push(PartBlock {
            id: id_rw,
            name: format!("Drawer {} Right", n),
            group_id,
            material_id: box_material_id,
            orientation: PartOrientation::VerticalYZ,
            position_mm: Vec3::new(box_x0 + box_outer_w - box_t, box_y0, wall_z),
            length_mm: box_h,
            width_mm: box_d,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges { l1: None, l2: None, w1: None, w2: box_edge_id },
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });
        created.push(id_rw);

        // 4. Inner back wall
        let id_bw = project.alloc_id();
        project.parts.push(PartBlock {
            id: id_bw,
            name: format!("Drawer {} Back", n),
            group_id,
            material_id: box_material_id,
            orientation: PartOrientation::FrontalXZ,
            position_mm: Vec3::new(box_x0 + box_t, box_y0, wall_z),
            length_mm: box_h,
            width_mm: box_inner_w,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges { l1: None, l2: None, w1: None, w2: box_edge_id },
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });
        created.push(id_bw);

        // 5. Inner front wall
        let id_fw = project.alloc_id();
        project.parts.push(PartBlock {
            id: id_fw,
            name: format!("Drawer {} Inner Front", n),
            group_id,
            material_id: box_material_id,
            orientation: PartOrientation::FrontalXZ,
            position_mm: Vec3::new(box_x0 + box_t, box_y0 + box_d - box_t, wall_z),
            length_mm: box_h,
            width_mm: box_inner_w,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges { l1: None, l2: None, w1: None, w2: box_edge_id },
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });
        created.push(id_fw);

        // 6. Drawer front facade (`is_facade = true`)
        let fac_z = fac_z_start + (fac_h + fgap) * (i as f32);
        let id_fac = project.alloc_id();
        project.parts.push(PartBlock {
            id: id_fac,
            name: format!("Drawer {} Front", n),
            group_id,
            material_id: facade_material_id,
            orientation: PartOrientation::FrontalXZ,
            position_mm: Vec3::new(fac_x0, fac_y, fac_z),
            length_mm: fac_h,
            width_mm: fac_w,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges {
                l1: facade_edge_id,
                l2: facade_edge_id,
                w1: facade_edge_id,
                w2: facade_edge_id,
            },
            visible: true,
            locked: false,
            is_facade: true,
            drill_holes: Vec::new(),
        });
        created.push(id_fac);
    }

    created
}

/// Renders a headless 2×2 quad-view PNG preview (Top XY, 3D Isometric, Front XZ, Side YZ)
/// with collision highlights so multimodal AI agents can visually inspect the assembled furniture.
pub fn render_project_preview_png(
    project: &Project,
    width: u32,
    height: u32,
    hide_facades: bool,
) -> Result<Vec<u8>, String> {
    let w = width.clamp(320, 1600);
    let h = height.clamp(240, 1200);
    let mut img = RgbImage::from_pixel(w, h, Rgb([18, 22, 28]));

    let hw = (w / 2) as i32;
    let hh = (h / 2) as i32;

    // Pane dividers
    for x in 0..w {
        img.put_pixel(x, hh as u32, Rgb([60, 70, 82]));
    }
    for y in 0..h {
        img.put_pixel(hw as u32, y, Rgb([60, 70, 82]));
    }

    // Collect visible parts + overall AABB
    let mut bmin = Vec3::splat(f32::INFINITY);
    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
    let mut visible: Vec<(&PartBlock, f32, [u8; 3])> = Vec::new();
    for p in &project.parts {
        if !project.is_part_visible(p) || (hide_facades && p.is_facade) {
            continue;
        }
        let mat = project.get_material(p.material_id);
        let thick = mat.map(|m| m.thickness_mm).unwrap_or(18.0);
        let rgb = mat.map(|m| m.color_rgb).unwrap_or([200, 180, 150]);
        let (pmin, pmax) = p.world_aabb(thick);
        bmin = bmin.min(pmin);
        bmax = bmax.max(pmax);
        visible.push((p, thick, rgb));
    }

    if !bmin.x.is_finite() {
        bmin = Vec3::ZERO;
        bmax = Vec3::new(800.0, 500.0, 720.0);
    }

    let report = analyze_project(project);

    // Helper: draw filled rectangle with border clipped to pane
    let draw_rect = |img: &mut RgbImage,
                     pane: (i32, i32, i32, i32),
                     x0: i32,
                     y0: i32,
                     x1: i32,
                     y1: i32,
                     fill: [u8; 3],
                     border: [u8; 3]| {
        let (px0, py0, px1, py1) = pane;
        let rx0 = x0.min(x1).max(px0);
        let rx1 = x0.max(x1).min(px1 - 1);
        let ry0 = y0.min(y1).max(py0);
        let ry1 = y0.max(y1).min(py1 - 1);
        if rx0 > rx1 || ry0 > ry1 {
            return;
        }
        for y in ry0..=ry1 {
            for x in rx0..=rx1 {
                let is_edge = x == rx0 || x == rx1 || y == ry0 || y == ry1;
                img.put_pixel(x as u32, y as u32, Rgb(if is_edge { border } else { fill }));
            }
        }
    };

    // Helper: draw Bresenham line clipped to pane
    let draw_line = |img: &mut RgbImage,
                     pane: (i32, i32, i32, i32),
                     mut x0: i32,
                     mut y0: i32,
                     x1: i32,
                     y1: i32,
                     col: [u8; 3]| {
        let (px0, py0, px1, py1) = pane;
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            if x0 >= px0 && x0 < px1 && y0 >= py0 && y0 < py1 {
                img.put_pixel(x0 as u32, y0 as u32, Rgb(col));
            }
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    };

    // 1. Ortho panes: TopXY (top-left), FrontXZ (bottom-left), SideYZ (bottom-right)
    type OrthoPaneSpec = ((i32, i32, i32, i32), fn(Vec3) -> Vec2);
    let panes: [OrthoPaneSpec; 3] = [
        ((0, 0, hw, hh), |v| Vec2::new(v.x, v.y)),        // Top XY
        ((0, hh, hw, h as i32), |v| Vec2::new(v.x, v.z)), // Front XZ
        ((hw, hh, w as i32, h as i32), |v| Vec2::new(v.y, v.z)), // Side YZ
    ];

    for (pane, proj_fn) in panes {
        let (px0, py0, px1, py1) = pane;
        let pad = 22.0_f32;
        let pmin_uv = proj_fn(bmin);
        let pmax_uv = proj_fn(bmax);
        let span_u = (pmax_uv.x - pmin_uv.x).max(10.0);
        let span_v = (pmax_uv.y - pmin_uv.y).max(10.0);
        let scale = (((px1 - px0) as f32 - pad * 2.0) / span_u)
            .min(((py1 - py0) as f32 - pad * 2.0) / span_v)
            .max(0.01);
        let cx = (px0 + px1) as f32 * 0.5;
        let cy = (py0 + py1) as f32 * 0.5;
        let mid_u = (pmin_uv.x + pmax_uv.x) * 0.5;
        let mid_v = (pmin_uv.y + pmax_uv.y) * 0.5;

        for &(p, thick, rgb) in &visible {
            let (a, b) = p.world_aabb(thick);
            let u0 = proj_fn(a);
            let u1 = proj_fn(b);
            let sx0 = (cx + (u0.x - mid_u) * scale) as i32;
            let sx1 = (cx + (u1.x - mid_u) * scale) as i32;
            let sy0 = (cy - (u1.y - mid_v) * scale) as i32;
            let sy1 = (cy - (u0.y - mid_v) * scale) as i32;
            let border = if report.is_part_colliding(p.id) {
                [255, 65, 65]
            } else if p.is_facade {
                [130, 210, 255]
            } else {
                [40, 48, 58]
            };
            draw_rect(&mut img, pane, sx0, sy0, sx1, sy1, rgb, border);
        }

        // Red collision overlap zones
        for c in &report.collisions {
            let u0 = proj_fn(c.overlap_min);
            let u1 = proj_fn(c.overlap_max);
            let sx0 = (cx + (u0.x - mid_u) * scale) as i32;
            let sx1 = (cx + (u1.x - mid_u) * scale) as i32;
            let sy0 = (cy - (u1.y - mid_v) * scale) as i32;
            let sy1 = (cy - (u0.y - mid_v) * scale) as i32;
            draw_rect(&mut img, pane, sx0, sy0, sx1, sy1, [235, 50, 50], [255, 110, 110]);
        }
    }

    // 2. Top-Right pane: 3D Isometric wireframe + depth-sorted shaded faces
    let iso_pane = (hw, 0, w as i32, hh);
    let iso_proj = |v: Vec3| -> Vec2 {
        // Isometric front-left view looking at (+X right, +Y front, +Z up)
        let ix = (v.x - v.y * 0.55) * 0.866;
        let iy = v.z + (v.x * 0.25 + v.y * 0.45);
        Vec2::new(ix, iy)
    };
    let mut iso_min = Vec2::splat(f32::INFINITY);
    let mut iso_max = Vec2::splat(f32::NEG_INFINITY);
    for &(p, thick, _) in &visible {
        for v in p.world_vertices(thick) {
            let q = iso_proj(v);
            iso_min = iso_min.min(q);
            iso_max = iso_max.max(q);
        }
    }
    if iso_min.x.is_finite() {
        let pad = 22.0_f32;
        let span_x = (iso_max.x - iso_min.x).max(10.0);
        let span_y = (iso_max.y - iso_min.y).max(10.0);
        let scale = (((iso_pane.2 - iso_pane.0) as f32 - pad * 2.0) / span_x)
            .min(((iso_pane.3 - iso_pane.1) as f32 - pad * 2.0) / span_y)
            .max(0.01);
        let cx = (iso_pane.0 + iso_pane.2) as f32 * 0.5;
        let cy = (iso_pane.1 + iso_pane.3) as f32 * 0.5;
        let mid = (iso_min + iso_max) * 0.5;

        const EDGES: [(usize, usize); 12] = [
            (0, 1), (1, 2), (2, 3), (3, 0),
            (4, 5), (5, 6), (6, 7), (7, 4),
            (0, 4), (1, 5), (2, 6), (3, 7),
        ];
        // Sort parts back-to-front by isometric depth
        let mut sorted = visible.clone();
        sorted.sort_by(|a, b| {
            let ca = a.0.world_center(a.1);
            let cb = b.0.world_center(b.1);
            let da = ca.x - ca.y * 1.4 - ca.z * 0.2;
            let db = cb.x - cb.y * 1.4 - cb.z * 0.2;
            db.total_cmp(&da)
        });

        for (p, thick, rgb) in sorted {
            let verts = p.world_vertices(thick);
            let scr: Vec<(i32, i32)> = verts
                .iter()
                .map(|&v| {
                    let q = iso_proj(v);
                    (
                        (cx + (q.x - mid.x) * scale) as i32,
                        (cy - (q.y - mid.y) * scale) as i32,
                    )
                })
                .collect();
            let line_col = if report.is_part_colliding(p.id) {
                [255, 70, 70]
            } else {
                rgb
            };
            for (i, j) in EDGES {
                draw_line(&mut img, iso_pane, scr[i].0, scr[i].1, scr[j].0, scr[j].1, line_col);
            }
        }
    }

    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .map_err(|e| format!("Failed to encode PNG preview: {}", e))?;
    Ok(out.into_inner())
}

/// Estimates the clear internal opening `[min..max]` and typical carcass board thickness (mm)
/// from either the currently selected parts (e.g., two side walls or a carcass) or all visible
/// non-facade parts of the project when nothing is selected.
pub fn detect_opening_from_parts(
    project: &Project,
    selected_ids: &[PartId],
) -> Option<(Vec3, Vec3, f32)> {
    let mut candidates: Vec<&PartBlock> = if !selected_ids.is_empty() {
        project
            .parts
            .iter()
            .filter(|p| p.visible && !p.is_facade && selected_ids.contains(&p.id))
            .collect()
    } else {
        Vec::new()
    };

    if candidates.is_empty() {
        candidates = project
            .parts
            .iter()
            .filter(|p| project.is_part_visible(p) && !p.is_facade)
            .collect();
    }

    if candidates.is_empty() {
        return None;
    }

    let mut outer_min = Vec3::splat(f32::MAX);
    let mut outer_max = Vec3::splat(f32::MIN);
    let mut thicknesses: Vec<f32> = Vec::new();

    for p in &candidates {
        let t = project.get_material_thickness(p.material_id);
        let (pmin, pmax) = p.world_aabb(t);
        outer_min = outer_min.min(pmin);
        outer_max = outer_max.max(pmax);
        if t > 6.5 {
            thicknesses.push(t);
        }
    }

    thicknesses.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let carcass_t = thicknesses
        .get(thicknesses.len() / 2)
        .copied()
        .unwrap_or(18.0);

    // 1. X opening: inner faces of leftmost/rightmost VerticalYZ panels near outer X bounds
    let mut verts: Vec<(f32, f32, Vec3, Vec3)> = candidates
        .iter()
        .filter(|p| p.orientation == PartOrientation::VerticalYZ)
        .map(|p| {
            let t = project.get_material_thickness(p.material_id);
            let (a, b) = p.world_aabb(t);
            (a.x, b.x, a, b)
        })
        .collect();
    verts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let (mut open_min_x, mut open_max_x) = if verts.len() >= 2 {
        (verts.first().unwrap().1, verts.last().unwrap().0)
    } else {
        (outer_min.x, outer_max.x)
    };

    // 2. Z opening: inner faces of lowest/highest HorizontalXY panels (ignoring FrontalXZ plinths)
    let mut horiz: Vec<(f32, f32)> = candidates
        .iter()
        .filter(|p| p.orientation == PartOrientation::HorizontalXY)
        .map(|p| {
            let t = project.get_material_thickness(p.material_id);
            let (a, b) = p.world_aabb(t);
            (a.z, b.z)
        })
        .collect();
    horiz.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let (mut open_min_z, mut open_max_z) = if horiz.len() >= 2 {
        (horiz.first().unwrap().1, horiz.last().unwrap().0)
    } else if horiz.len() == 1 {
        let h = horiz[0];
        if (h.0 - outer_min.z).abs() < (outer_max.z - h.1).abs() {
            (h.1, outer_max.z)
        } else {
            (outer_min.z, h.0)
        }
    } else {
        (outer_min.z, outer_max.z)
    };

    // 3. Y opening: skip thin HDF back panel (<= 6.5 mm) sitting at the rear
    let mut open_min_y = outer_min.y;
    for p in &candidates {
        let t = project.get_material_thickness(p.material_id);
        if p.orientation == PartOrientation::FrontalXZ && t <= 6.5 {
            let (a, b) = p.world_aabb(t);
            if (a.y - outer_min.y).abs() < 15.0 {
                open_min_y = open_min_y.max(b.y);
            }
        }
    }
    let open_max_y = outer_max.y;

    // Fallback guards if selected parts didn't enclose a valid clear span
    if open_max_x - open_min_x < 20.0 {
        open_min_x = outer_min.x;
        open_max_x = outer_max.x;
    }
    if open_max_z - open_min_z < 20.0 {
        open_min_z = outer_min.z;
        open_max_z = outer_max.z;
    }
    if open_max_y - open_min_y < 20.0 {
        open_min_y = outer_min.y;
    }

    Some((
        Vec3::new(open_min_x, open_min_y, open_min_z),
        Vec3::new(open_max_x, open_max_y, open_max_z),
        carcass_t,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_opening_from_carcass_and_two_sides() {
        let mut proj = Project::new_empty("Opening Detect Test");
        let mat_id = proj.materials[0].id;
        let back_id = proj.materials.iter().find(|m| m.thickness_mm <= 4.0).map(|m| m.id);

        let (_gid, ids, inner_min, inner_max) = build_carcass(
            &mut proj,
            &CarcassParams {
                width_mm: 900.0,
                height_mm: 2000.0,
                depth_mm: 550.0,
                origin_mm: Vec3::new(100.0, 0.0, 0.0),
                plinth_height_mm: 100.0,
                material_id: mat_id,
                back_material_id: back_id,
                front_edge_id: None,
                group_name: "Wardrobe".to_string(),
                include_back: true,
            },
        );

        // 1. Whole project auto-detect matches build_carcass inner opening exactly
        let (det_min, det_max, t) =
            detect_opening_from_parts(&proj, &[]).expect("Should detect opening");
        assert!((det_min - inner_min).length() < 0.1, "min mismatch: {:?} vs {:?}", det_min, inner_min);
        assert!((det_max - inner_max).length() < 0.1, "max mismatch: {:?} vs {:?}", det_max, inner_max);
        assert!((t - proj.get_material_thickness(mat_id)).abs() < 0.1);

        // 2. Selecting only left and right sides (ids[0], ids[1]) detects X span between them
        let (s_min, s_max, _) =
            detect_opening_from_parts(&proj, &[ids[0], ids[1]]).expect("Should detect between sides");
        assert!((s_min.x - inner_min.x).abs() < 0.1);
        assert!((s_max.x - inner_max.x).abs() < 0.1);
    }

    #[test]
    fn test_wizard_full_cabinet_with_shelves_doors_and_drawers_has_zero_collisions() {
        let mut proj = Project::new_empty("WizardTest");
        let mat_id = proj.materials[0].id; // 18 mm
        let back_id = proj.materials.iter().find(|m| m.thickness_mm < 6.0).map(|m| m.id);
        let edge_id = proj.edge_bandings.first().map(|e| e.id);

        // 1. Build 800 x 1800 x 500 carcass with 100 mm plinth
        let (gid, carcass_ids, inner_min, inner_max) = build_carcass(
            &mut proj,
            &CarcassParams {
                width_mm: 800.0,
                height_mm: 1800.0,
                depth_mm: 500.0,
                origin_mm: Vec3::ZERO,
                plinth_height_mm: 100.0,
                material_id: mat_id,
                back_material_id: back_id,
                front_edge_id: edge_id,
                group_name: "Carcass".to_string(),
                include_back: true,
            },
        );
        assert!(carcass_ids.len() >= 5);

        // 2. Add 3 shelves in upper half (Z: 900..inner_max.z)
        let upper_min = Vec3::new(inner_min.x, inner_min.y, 900.0);
        let shelf_ids = fill_opening_shelves(
            &mut proj,
            upper_min,
            inner_max,
            3,
            mat_id,
            Some(gid),
            edge_id,
            10.0,
            "Shelf",
        );
        assert_eq!(shelf_ids.len(), 3);

        // 3. Add 2 overlay doors on upper half
        let door_ids = add_doors_to_opening(
            &mut proj,
            0.0,
            800.0,
            900.0,
            1800.0,
            500.0,
            2,
            DoorStyle::Overlay,
            2.0,
            mat_id,
            Some(gid),
            edge_id,
            "Door",
        );
        assert_eq!(door_ids.len(), 2);
        assert!(door_ids.iter().all(|id| proj.parts.iter().find(|p| p.id == *id).unwrap().is_facade));

        // 4. Add 3 drawers in lower half (Z: inner_min.z..880)
        let lower_max = Vec3::new(inner_max.x, inner_max.y, 880.0);
        let drawer_ids = add_drawers_to_opening(
            &mut proj,
            inner_min,
            lower_max,
            3,
            12.7,
            3.0,
            mat_id,
            back_id.unwrap_or(mat_id),
            mat_id,
            Some(gid),
            edge_id,
            edge_id,
            true,
            18.0,
        );
        assert_eq!(drawer_ids.len(), 18); // 3 drawers * 6 parts each

        let report = analyze_project(&proj);
        assert!(
            report.collisions.is_empty(),
            "Wizard-built cabinet must have zero collisions: {:?}",
            report.collisions
        );

        let png = render_project_preview_png(&proj, 640, 480, false).expect("PNG must render");
        assert!(png.len() > 200);
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn test_drawers_compact_and_shallow_opening_have_zero_collisions() {
        let mut proj = Project::new_empty("Compact Drawers Test");
        let mat_id = proj.materials[0].id;
        let back_id = proj.materials.iter().find(|m| m.thickness_mm <= 4.0).map(|m| m.id);
        let (gid, _, inner_min, inner_max) = build_carcass(
            &mut proj,
            &CarcassParams {
                width_mm: 500.0,
                height_mm: 400.0,
                depth_mm: 120.0, // Shallow cabinet!
                origin_mm: Vec3::ZERO,
                plinth_height_mm: 0.0,
                material_id: mat_id,
                back_material_id: back_id,
                front_edge_id: None,
                group_name: "Shallow".to_string(),
                include_back: true,
            },
        );
        // 6 compact drawers inside ~364 mm tall, ~117 mm deep opening (inset facade)
        let ids = add_drawers_to_opening(
            &mut proj,
            inner_min,
            inner_max,
            6,
            12.7,
            2.0,
            mat_id,
            back_id.unwrap_or(mat_id),
            mat_id,
            Some(gid),
            None,
            None,
            false,
            18.0,
        );
        assert_eq!(ids.len(), 36);
        let report = analyze_project(&proj);
        assert!(
            report.collisions.is_empty(),
            "Compact shallow drawers must have zero collisions: {:?}",
            report.collisions
        );
    }
}
