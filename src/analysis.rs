use crate::model::{PartBlock, PartId, PartOrientation, Project};
use crate::snapping::OrthoAxis;
use glam::{Vec2, Vec3};
use std::collections::HashSet;

/// Minimum penetration depth (mm) required to classify two parts as colliding.
/// Flush 0 mm joints and minor floating-point noise are ignored.
pub const COLLISION_EPS_MM: f32 = 0.2;

/// Detected 3D intersection between two visible furniture parts.
#[derive(Clone, Debug)]
pub struct CollisionIssue {
    pub part_a: PartId,
    pub part_b: PartId,
    pub name_a: String,
    pub name_b: String,
    pub penetration_mm: f32,
    pub overlap_min: Vec3,
    pub overlap_max: Vec3,
}

/// Warning for a horizontal panel whose unsupported span exceeds safe deflection limits.
#[derive(Clone, Debug)]
pub struct ShelfSpanWarning {
    pub part_id: PartId,
    pub part_name: String,
    pub max_span_mm: f32,
    pub recommended_max_mm: f32,
    pub thickness_mm: f32,
}

/// Aggregated engineering check results for the current project state.
#[derive(Clone, Debug, Default)]
pub struct EngineeringReport {
    pub collisions: Vec<CollisionIssue>,
    pub shelf_warnings: Vec<ShelfSpanWarning>,
    pub colliding_ids: HashSet<PartId>,
    pub sag_warning_ids: HashSet<PartId>,
}

impl EngineeringReport {
    pub fn total_issues(&self) -> usize {
        self.collisions.len() + self.shelf_warnings.len()
    }

    pub fn is_part_colliding(&self, id: PartId) -> bool {
        self.colliding_ids.contains(&id)
    }

    pub fn is_part_sag_warning(&self, id: PartId) -> bool {
        self.sag_warning_ids.contains(&id)
    }
}

/// Axis for the interactive 3D section cut plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SectionPlaneAxis {
    #[default]
    None,
    X,
    Y,
    Z,
}

/// Non-destructive 3D section cut plane state (viewport-only).
#[derive(Clone, Copy, Debug)]
pub struct SectionPlane {
    pub axis: SectionPlaneAxis,
    /// Cut coordinate in world millimeters along `axis`.
    pub pos_mm: f32,
    /// If false, hides parts with center > pos_mm; if true, hides parts with center < pos_mm.
    pub flip: bool,
}

impl Default for SectionPlane {
    fn default() -> Self {
        Self {
            axis: SectionPlaneAxis::None,
            pos_mm: 400.0,
            flip: false,
        }
    }
}

impl SectionPlane {
    pub fn is_active(&self) -> bool {
        self.axis != SectionPlaneAxis::None
    }

    /// Returns true if a part with the given world-space center should be hidden by this section plane.
    pub fn clips_point(&self, center: Vec3) -> bool {
        let coord = match self.axis {
            SectionPlaneAxis::None => return false,
            SectionPlaneAxis::X => center.x,
            SectionPlaneAxis::Y => center.y,
            SectionPlaneAxis::Z => center.z,
        };
        if self.flip {
            coord < self.pos_mm
        } else {
            coord > self.pos_mm
        }
    }
}

/// Clear internal opening / spacing dimension line for 2D orthographic viewports.
#[derive(Clone, Debug)]
pub struct SectionDimLine {
    pub start_uv: Vec2,
    pub end_uv: Vec2,
    pub distance_mm: f32,
    pub is_horizontal: bool,
}

/// Returns true if the part is marked with the explicit `is_facade` flag.
/// Works identically for straight cabinets, L-shaped kitchens (any wall orientation),
/// and 45° diagonal corner doors without ever touching shelves or side uprights.
#[inline]
pub fn is_facade_part(_project: &Project, part: &PartBlock) -> bool {
    part.is_facade
}

/// Returns the recommended maximum unsupported span (mm) for a horizontal shelf
/// based on its sheet material thickness (e.g., 16 mm -> 712 mm, 18 mm -> 801 mm, 25 mm -> 1112 mm).
pub fn recommended_max_shelf_span_mm(thickness_mm: f32) -> f32 {
    (thickness_mm * 44.5).clamp(300.0, 1200.0)
}

/// Computes exact 3D OBB penetration depth between two parts using the Separating Axis Theorem (SAT).
/// Returns `Some(penetration_mm)` if penetration exceeds `COLLISION_EPS_MM`.
pub fn obb_penetration_mm(
    a: &PartBlock,
    thick_a: f32,
    b: &PartBlock,
    thick_b: f32,
) -> Option<(f32, Vec3, Vec3)> {
    let (amin, amax) = a.world_aabb(thick_a);
    let (bmin, bmax) = b.world_aabb(thick_b);

    // Fast AABB broad-phase rejection
    let ox = amax.x.min(bmax.x) - amin.x.max(bmin.x);
    if ox <= COLLISION_EPS_MM {
        return None;
    }
    let oy = amax.y.min(bmax.y) - amin.y.max(bmin.y);
    if oy <= COLLISION_EPS_MM {
        return None;
    }
    let oz = amax.z.min(bmax.z) - amin.z.max(bmin.z);
    if oz <= COLLISION_EPS_MM {
        return None;
    }

    let overlap_min = amin.max(bmin);
    let overlap_max = amax.min(bmax);

    // Fast exact path when both parts are axis-aligned
    if a.yaw_deg.abs() < 0.05 && b.yaw_deg.abs() < 0.05 {
        let depth = ox.min(oy).min(oz);
        if depth > COLLISION_EPS_MM {
            return Some((depth, overlap_min, overlap_max));
        }
        return None;
    }

    // Full 3D SAT for rotated OBBs
    let verts_a = a.world_vertices(thick_a);
    let verts_b = b.world_vertices(thick_b);
    let rot_a = a.rotation_matrix();
    let rot_b = b.rotation_matrix();

    let axes_a = [
        rot_a * Vec3::X,
        rot_a * Vec3::Y,
        rot_a * Vec3::Z,
    ];
    let axes_b = [
        rot_b * Vec3::X,
        rot_b * Vec3::Y,
        rot_b * Vec3::Z,
    ];

    let mut test_axes = Vec::with_capacity(15);
    test_axes.extend_from_slice(&axes_a);
    test_axes.extend_from_slice(&axes_b);
    for ea in &axes_a {
        for eb in &axes_b {
            let c = ea.cross(*eb);
            let len_sq = c.length_squared();
            if len_sq > 1e-6 {
                test_axes.push(c / len_sq.sqrt());
            }
        }
    }

    let mut min_penetration = f32::INFINITY;
    for axis in test_axes {
        let (mut min_a, mut max_a) = (f32::INFINITY, f32::NEG_INFINITY);
        for v in &verts_a {
            let p = v.dot(axis);
            min_a = min_a.min(p);
            max_a = max_a.max(p);
        }
        let (mut min_b, mut max_b) = (f32::INFINITY, f32::NEG_INFINITY);
        for v in &verts_b {
            let p = v.dot(axis);
            min_b = min_b.min(p);
            max_b = max_b.max(p);
        }
        let overlap = max_a.min(max_b) - min_a.max(min_b);
        if overlap <= COLLISION_EPS_MM {
            return None;
        }
        min_penetration = min_penetration.min(overlap);
    }

    if min_penetration > COLLISION_EPS_MM && min_penetration.is_finite() {
        Some((min_penetration, overlap_min, overlap_max))
    } else {
        None
    }
}

/// Runs all engineering checks (3D part collisions and unsupported horizontal shelf spans)
/// on visible parts of the project.
pub fn analyze_project(project: &Project) -> EngineeringReport {
    let mut report = EngineeringReport::default();

    let visible_parts: Vec<(&PartBlock, f32, Vec3, Vec3)> = project
        .parts
        .iter()
        .filter(|p| project.is_part_visible(p))
        .map(|p| {
            let t = project.get_material_thickness(p.material_id);
            let (bmin, bmax) = p.world_aabb(t);
            (p, t, bmin, bmax)
        })
        .collect();

    // 1. Pairwise collision detection
    for i in 0..visible_parts.len() {
        let (pa, ta, _, _) = visible_parts[i];
        for j in (i + 1)..visible_parts.len() {
            let (pb, tb, _, _) = visible_parts[j];
            if let Some((pen, omin, omax)) = obb_penetration_mm(pa, ta, pb, tb) {
                report.colliding_ids.insert(pa.id);
                report.colliding_ids.insert(pb.id);
                report.collisions.push(CollisionIssue {
                    part_a: pa.id,
                    part_b: pb.id,
                    name_a: pa.name.clone(),
                    name_b: pb.name.clone(),
                    penetration_mm: pen,
                    overlap_min: omin,
                    overlap_max: omax,
                });
            }
        }
    }

    // 2. Unsupported span (sagging) check for horizontal shelves
    for &(part, thick, smin, smax) in &visible_parts {
        if part.orientation != PartOrientation::HorizontalXY || part.yaw_deg.abs() >= 0.05 {
            continue;
        }
        // Bottom panels resting directly on the floor (Z <= 5 mm) do not sag
        if smin.z <= 5.0 {
            continue;
        }
        let rec_max = recommended_max_shelf_span_mm(thick);
        let total_span_x = smax.x - smin.x;
        if total_span_x <= rec_max {
            continue;
        }

        // Collect X intervals of vertical/underneath supports touching this shelf
        let mut supports_x: Vec<(f32, f32)> = Vec::new();
        for &(other, _, omin, omax) in &visible_parts {
            if other.id == part.id {
                continue;
            }
            // Must overlap in Y (depth) by at least 15 mm to act as a real support
            let overlap_y = smax.y.min(omax.y) - smin.y.max(omin.y);
            if overlap_y < 15.0 {
                continue;
            }

            // Support from underneath (e.g., vertical divider or base cabinet beneath)
            let touches_bottom = omax.z >= smin.z - 2.0 && omin.z < smin.z - 1.0 && omax.z <= smax.z + 2.0;
            // Side panel / partition abutting the shelf edge (fastened via shelf pins / confirmats)
            let abuts_side = omin.z <= smin.z + 2.0
                && omax.z >= smax.z - 2.0
                && ((omax.x - smin.x).abs() <= 2.5 || (omin.x - smax.x).abs() <= 2.5);

            if touches_bottom {
                let cx0 = omin.x.clamp(smin.x, smax.x);
                let cx1 = omax.x.clamp(smin.x, smax.x);
                if cx1 > cx0 - 0.1 {
                    supports_x.push((cx0, cx1));
                }
            } else if abuts_side {
                if (omax.x - smin.x).abs() <= 2.5 {
                    supports_x.push((smin.x, smin.x));
                } else {
                    supports_x.push((smax.x, smax.x));
                }
            }
        }

        let max_span = compute_max_clear_span(smin.x, smax.x, &mut supports_x);
        if max_span > rec_max + 1.0 {
            report.sag_warning_ids.insert(part.id);
            report.shelf_warnings.push(ShelfSpanWarning {
                part_id: part.id,
                part_name: part.name.clone(),
                max_span_mm: max_span,
                recommended_max_mm: rec_max,
                thickness_mm: thick,
            });
        }
    }

    report
}

/// Computes the largest unsupported gap within `[start, end]` given support intervals.
fn compute_max_clear_span(start: f32, end: f32, supports: &mut Vec<(f32, f32)>) -> f32 {
    if supports.is_empty() {
        return (end - start).max(0.0);
    }
    supports.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut merged: Vec<(f32, f32)> = Vec::with_capacity(supports.len());
    for &(a, b) in supports.iter() {
        if let Some(last) = merged.last_mut() {
            if a <= last.1 + 1.0 {
                last.1 = last.1.max(b);
                continue;
            }
        }
        merged.push((a, b));
    }

    let mut max_gap = (merged[0].0 - start).max(0.0);
    for w in merged.windows(2) {
        let gap = (w[1].0 - w[0].1).max(0.0);
        if gap > max_gap {
            max_gap = gap;
        }
    }
    let tail_gap = (end - merged.last().unwrap().1).max(0.0);
    max_gap.max(tail_gap)
}

/// Computes automatic internal section opening & shelf spacing dimension chains
/// for a given 2D orthographic viewport.
pub fn compute_section_dimensions_2d(
    project: &Project,
    axis: OrthoAxis,
    hide_facades: bool,
) -> Vec<SectionDimLine> {
    let mut dims = Vec::new();

    let parts: Vec<(&PartBlock, Vec3, Vec3)> = project
        .parts
        .iter()
        .filter(|p| {
            project.is_part_visible(p)
                && p.yaw_deg.abs() < 0.05
                && !(hide_facades && is_facade_part(project, p))
        })
        .map(|p| {
            let t = project.get_material_thickness(p.material_id);
            let (bmin, bmax) = p.world_aabb(t);
            (p, bmin, bmax)
        })
        .collect();

    if parts.is_empty() {
        return dims;
    }

    match axis {
        OrthoAxis::FrontXZ => {
            // 1. Horizontal clear openings between vertical panels (VerticalYZ)
            let mut verticals: Vec<(Vec3, Vec3)> = parts
                .iter()
                .filter(|(p, _, _)| p.orientation == PartOrientation::VerticalYZ)
                .map(|(_, bmin, bmax)| (*bmin, *bmax))
                .collect();
            verticals.sort_by(|a, b| a.0.x.total_cmp(&b.0.x));

            // Deduplicate verticals that sit at almost the same X plane (e.g. stacked dividers)
            let mut x_bays: Vec<(f32, f32, f32, f32)> = Vec::new(); // (x0, x1, z_min, z_max)
            for i in 0..verticals.len() {
                let (amin, amax) = verticals[i];
                // Find nearest vertical to the right with Z overlap >= 80 mm
                if let Some((bmin, bmax)) = verticals
                    .iter()
                    .skip(i + 1)
                    .find(|(bmin, bmax)| {
                        bmin.x > amax.x + 25.0
                            && (amax.z.min(bmax.z) - amin.z.max(bmin.z)) >= 80.0
                    })
                {
                    let gap_x = bmin.x - amax.x;
                    let z_lo = amin.z.max(bmin.z);
                    let z_hi = amax.z.min(bmax.z);
                    // Avoid duplicate identical X bays
                    let already = x_bays
                        .iter()
                        .any(|&(x0, x1, _, _)| (x0 - amax.x).abs() < 2.0 && (x1 - bmin.x).abs() < 2.0);
                    if !already {
                        x_bays.push((amax.x, bmin.x, z_lo, z_hi));
                        let z_pos = z_hi - (z_hi - z_lo).min(80.0) * 0.45;
                        dims.push(SectionDimLine {
                            start_uv: Vec2::new(amax.x, z_pos),
                            end_uv: Vec2::new(bmin.x, z_pos),
                            distance_mm: gap_x,
                            is_horizontal: true,
                        });
                    }
                }
            }

            // 2. Vertical shelf spacings inside each bay (or overall if no bays)
            let horizontals: Vec<(Vec3, Vec3)> = parts
                .iter()
                .filter(|(p, _, _)| p.orientation == PartOrientation::HorizontalXY)
                .map(|(_, bmin, bmax)| (*bmin, *bmax))
                .collect();

            let bay_ranges: Vec<(f32, f32)> = if x_bays.is_empty() {
                let min_x = parts.iter().map(|(_, a, _)| a.x).fold(f32::INFINITY, f32::min);
                let max_x = parts.iter().map(|(_, _, b)| b.x).fold(f32::NEG_INFINITY, f32::max);
                vec![(min_x, max_x)]
            } else {
                x_bays.iter().map(|&(x0, x1, _, _)| (x0, x1)).collect()
            };

            for (bx0, bx1) in bay_ranges {
                let cx = (bx0 + bx1) * 0.5;
                let mut bay_shelves: Vec<(f32, f32)> = horizontals
                    .iter()
                    .filter(|(hmin, hmax)| {
                        let ov = bx1.min(hmax.x) - bx0.max(hmin.x);
                        ov >= (bx1 - bx0).min(50.0) * 0.5
                    })
                    .map(|(hmin, hmax)| (hmin.z, hmax.z))
                    .collect();
                bay_shelves.sort_by(|a, b| a.0.total_cmp(&b.0));

                for w in bay_shelves.windows(2) {
                    let gap_z = w[1].0 - w[0].1;
                    if gap_z >= 25.0 {
                        dims.push(SectionDimLine {
                            start_uv: Vec2::new(cx, w[0].1),
                            end_uv: Vec2::new(cx, w[1].0),
                            distance_mm: gap_z,
                            is_horizontal: false,
                        });
                    }
                }
            }
        }
        OrthoAxis::TopXY => {
            let mut verticals: Vec<(Vec3, Vec3)> = parts
                .iter()
                .filter(|(p, _, _)| p.orientation == PartOrientation::VerticalYZ)
                .map(|(_, bmin, bmax)| (*bmin, *bmax))
                .collect();
            verticals.sort_by(|a, b| a.0.x.total_cmp(&b.0.x));

            let mut seen: Vec<(f32, f32)> = Vec::new();
            for i in 0..verticals.len() {
                let (amin, amax) = verticals[i];
                if let Some((bmin, bmax)) = verticals
                    .iter()
                    .skip(i + 1)
                    .find(|(bmin, bmax)| {
                        bmin.x > amax.x + 25.0
                            && (amax.y.min(bmax.y) - amin.y.max(bmin.y)) >= 50.0
                    })
                {
                    if !seen.iter().any(|&(x0, x1)| (x0 - amax.x).abs() < 2.0 && (x1 - bmin.x).abs() < 2.0) {
                        seen.push((amax.x, bmin.x));
                        let y_mid = (amin.y.max(bmin.y) + amax.y.min(bmax.y)) * 0.5;
                        dims.push(SectionDimLine {
                            start_uv: Vec2::new(amax.x, y_mid),
                            end_uv: Vec2::new(bmin.x, y_mid),
                            distance_mm: bmin.x - amax.x,
                            is_horizontal: true,
                        });
                    }
                }
            }
        }
        OrthoAxis::SideYZ => {
            let mut horizontals: Vec<(Vec3, Vec3)> = parts
                .iter()
                .filter(|(p, _, _)| p.orientation == PartOrientation::HorizontalXY)
                .map(|(_, bmin, bmax)| (*bmin, *bmax))
                .collect();
            horizontals.sort_by(|a, b| a.0.z.total_cmp(&b.0.z));

            let mut dedup: Vec<(f32, f32, f32, f32)> = Vec::new(); // (z_min, z_max, y_min, y_max)
            for (hmin, hmax) in horizontals {
                if let Some(last) = dedup.last_mut() {
                    if (last.0 - hmin.z).abs() < 2.0 && (last.1 - hmax.z).abs() < 2.0 {
                        last.2 = last.2.min(hmin.y);
                        last.3 = last.3.max(hmax.y);
                        continue;
                    }
                }
                dedup.push((hmin.z, hmax.z, hmin.y, hmax.y));
            }

            for w in dedup.windows(2) {
                let gap_z = w[1].0 - w[0].1;
                if gap_z >= 25.0 {
                    let y_lo = w[0].2.max(w[1].2);
                    let y_hi = w[0].3.min(w[1].3);
                    let y_mid = if y_hi > y_lo {
                        (y_lo + y_hi) * 0.5
                    } else {
                        (w[0].2 + w[0].3) * 0.5
                    };
                    dims.push(SectionDimLine {
                        start_uv: Vec2::new(y_mid, w[0].1),
                        end_uv: Vec2::new(y_mid, w[1].0),
                        distance_mm: gap_z,
                        is_horizontal: false,
                    });
                }
            }
        }
    }

    dims
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PartEdges, Project};

    #[test]
    fn test_demo_cabinet_has_no_false_collisions() {
        let proj = Project::new_demo_cabinet();
        let report = analyze_project(&proj);
        assert!(
            report.collisions.is_empty(),
            "Demo cabinet flush joints must not trigger collisions: {:?}",
            report.collisions
        );
    }

    #[test]
    fn test_detects_real_collision_and_ignores_flush_joint() {
        let mut proj = Project::new_empty("CollisionTest");
        let mat_id = proj.materials[0].id; // 18 mm

        // Part 1: Left side panel X in [0..18], Y in [0..500], Z in [0..720]
        let id1 = proj.alloc_id();
        proj.parts.push(PartBlock {
            id: id1,
            name: "Side".to_string(),
            group_id: None,
            material_id: mat_id,
            orientation: PartOrientation::VerticalYZ,
            position_mm: Vec3::new(0.0, 0.0, 0.0),
            length_mm: 720.0,
            width_mm: 500.0,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges::default(),
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });

        // Part 2: Shelf flush at X = 18 -> NO collision
        let id2 = proj.alloc_id();
        proj.parts.push(PartBlock {
            id: id2,
            name: "Shelf".to_string(),
            group_id: None,
            material_id: mat_id,
            orientation: PartOrientation::HorizontalXY,
            position_mm: Vec3::new(18.0, 0.0, 300.0),
            length_mm: 500.0,
            width_mm: 500.0,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges::default(),
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });

        assert!(analyze_project(&proj).collisions.is_empty());

        // Shift shelf 5 mm into side panel -> collision with ~5 mm penetration
        proj.parts[1].position_mm.x = 13.0;
        let report = analyze_project(&proj);
        assert_eq!(report.collisions.len(), 1);
        assert!((report.collisions[0].penetration_mm - 5.0).abs() < 0.05);
        assert!(report.is_part_colliding(id1));
        assert!(report.is_part_colliding(id2));
    }

    #[test]
    fn test_shelf_sag_warning_triggered_and_resolved_by_divider() {
        let mut proj = Project::new_empty("SagTest");
        let mat_id = proj.materials[0].id; // 18 mm -> max recommended ~801 mm

        // Wide unsupported shelf: 1100 mm at Z = 400 mm
        let shelf_id = proj.alloc_id();
        proj.parts.push(PartBlock {
            id: shelf_id,
            name: "Wide Shelf".to_string(),
            group_id: None,
            material_id: mat_id,
            orientation: PartOrientation::HorizontalXY,
            position_mm: Vec3::new(0.0, 0.0, 400.0),
            length_mm: 1100.0,
            width_mm: 400.0,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges::default(),
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });

        let r1 = analyze_project(&proj);
        assert_eq!(r1.shelf_warnings.len(), 1);
        assert!((r1.shelf_warnings[0].max_span_mm - 1100.0).abs() < 0.5);

        // Add central vertical divider underneath shelf (X in [541..559], Z in [0..400])
        let div_id = proj.alloc_id();
        proj.parts.push(PartBlock {
            id: div_id,
            name: "Center Divider".to_string(),
            group_id: None,
            material_id: mat_id,
            orientation: PartOrientation::VerticalYZ,
            position_mm: Vec3::new(541.0, 0.0, 0.0),
            length_mm: 400.0,
            width_mm: 400.0,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges::default(),
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });

        let r2 = analyze_project(&proj);
        assert!(
            r2.shelf_warnings.is_empty(),
            "Center divider splits 1100 mm shelf into two ~541 mm spans, should clear warning: {:?}",
            r2.shelf_warnings
        );
    }

    #[test]
    fn test_section_dims_and_facade_detection_on_demo_cabinet() {
        let proj = Project::new_demo_cabinet();
        let facades: Vec<&PartBlock> = proj
            .parts
            .iter()
            .filter(|p| is_facade_part(&proj, p))
            .collect();
        assert_eq!(
            facades.len(),
            2,
            "Demo 2-door cabinet must hide ONLY the 2 doors (never shelves, sides, or back wall), got: {:?}",
            facades.iter().map(|p| &p.name).collect::<Vec<_>>()
        );
        for f in &facades {
            assert_eq!(f.orientation, PartOrientation::FrontalXZ);
        }

        let front_dims = compute_section_dimensions_2d(&proj, OrthoAxis::FrontXZ, true);
        assert!(
            !front_dims.is_empty(),
            "Demo cabinet FrontXZ should produce internal opening / shelf spacing dims"
        );
    }

    #[test]
    fn test_shelves_and_plinth_never_hidden_even_in_door_named_group() {
        let mut proj = Project::new_empty("Шкаф 2-дверный");
        proj.groups[0].name = "Фасады и двери".to_string();
        let gid = Some(proj.groups[0].id);
        let mat_id = proj.materials[0].id; // 18 mm

        // Shelf inside a group named "Фасады и двери" -> must NOT be classified as facade!
        let shelf = PartBlock {
            id: proj.alloc_id(),
            name: "Полка внутренняя".to_string(),
            group_id: gid,
            material_id: mat_id,
            orientation: PartOrientation::HorizontalXY,
            position_mm: Vec3::new(18.0, 0.0, 400.0),
            length_mm: 764.0,
            width_mm: 500.0,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges::default(),
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        };
        // Floor plinth (FrontalXZ, 100 mm tall at Z=0) -> must NOT be classified as facade!
        let plinth = PartBlock {
            id: proj.alloc_id(),
            name: "Панель XZ 2".to_string(),
            group_id: gid,
            material_id: mat_id,
            orientation: PartOrientation::FrontalXZ,
            position_mm: Vec3::new(18.0, 460.0, 0.0),
            length_mm: 100.0,
            width_mm: 764.0,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges::default(),
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        };
        // Actual door on perpendicular wing of an L-shaped kitchen (VerticalYZ!) with explicit `is_facade = true`
        let door = PartBlock {
            id: proj.alloc_id(),
            name: "Панель YZ (дверца крыла Б)".to_string(),
            group_id: gid,
            material_id: mat_id,
            orientation: PartOrientation::VerticalYZ,
            position_mm: Vec3::new(600.0, 2.0, 102.0),
            length_mm: 616.0,
            width_mm: 396.0,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: PartEdges::default(),
            visible: true,
            locked: false,
            is_facade: true,
            drill_holes: Vec::new(),
        };
        proj.parts.extend([shelf.clone(), plinth.clone(), door.clone()]);

        assert!(!is_facade_part(&proj, &shelf));
        assert!(!is_facade_part(&proj, &plinth));
        assert!(is_facade_part(&proj, &door));
    }

    #[test]
    fn test_legacy_json_migration_marks_only_named_doors() {
        let mut proj = Project::new_demo_cabinet();
        for p in &mut proj.parts {
            p.is_facade = false;
        }
        // Simulate old JSON without `"is_facade"` key
        proj.migrate_legacy_facades_if_needed("{\"name\":\"Legacy\"}");
        let flagged: Vec<&str> = proj
            .parts
            .iter()
            .filter(|p| p.is_facade)
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(flagged.len(), 2);
    }

    #[test]
    fn test_section_plane_clipping() {
        let mut sp = SectionPlane::default();
        assert!(!sp.is_active());
        assert!(!sp.clips_point(Vec3::new(500.0, 500.0, 500.0)));

        sp.axis = SectionPlaneAxis::Y;
        sp.pos_mm = 250.0;
        sp.flip = false;
        assert!(sp.clips_point(Vec3::new(100.0, 300.0, 100.0)));
        assert!(!sp.clips_point(Vec3::new(100.0, 100.0, 100.0)));

        sp.flip = true;
        assert!(!sp.clips_point(Vec3::new(100.0, 300.0, 100.0)));
        assert!(sp.clips_point(Vec3::new(100.0, 100.0, 100.0)));
    }
}
