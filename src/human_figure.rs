use crate::model::Project;
use glam::{Mat3, Vec3};

/// Which side of the furniture product the reference human figure stands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HumanPlacementSide {
    #[default]
    Right,
    Left,
}

/// Non-destructive 3D scale & reach reference human figure configuration (viewport-only).
#[derive(Clone, Copy, Debug)]
pub struct HumanFigureConfig {
    /// Whether the 3D human reference figure is currently shown in the 3D viewport.
    pub visible: bool,
    /// Standing height of the human figure in millimeters (default: 1750 mm = 175 cm).
    pub height_mm: f32,
    /// Which side of the furniture product the figure stands beside.
    pub side: HumanPlacementSide,
}

impl Default for HumanFigureConfig {
    fn default() -> Self {
        Self {
            visible: false,
            height_mm: 1750.0,
            side: HumanPlacementSide::Right,
        }
    }
}

impl HumanFigureConfig {
    /// Overhead standing reach height (mm) with one arm raised straight upward without a stool.
    /// Anthropometric average is ~1.24 × standing height (e.g., 1750 mm -> 2170 mm).
    pub fn reach_height_mm(&self) -> f32 {
        (self.height_mm * 1.24).round()
    }
}

/// A single shaded 3D oriented box segment of the stylized human mannequin.
#[derive(Clone, Copy, Debug)]
pub struct HumanBox3D {
    pub center: Vec3,
    pub half_size: Vec3,
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    pub color_rgb: [u8; 3],
}

impl HumanBox3D {
    /// Returns the 8 world-space vertices of this box (same winding order as `PartBlock::world_vertices`).
    pub fn world_vertices(&self) -> [Vec3; 8] {
        let rot = Mat3::from_rotation_z(self.rot_z)
            * Mat3::from_rotation_y(self.rot_y)
            * Mat3::from_rotation_x(self.rot_x);
        let h = self.half_size;
        let local = [
            Vec3::new(-h.x, -h.y, -h.z),
            Vec3::new(h.x, -h.y, -h.z),
            Vec3::new(h.x, h.y, -h.z),
            Vec3::new(-h.x, h.y, -h.z),
            Vec3::new(-h.x, -h.y, h.z),
            Vec3::new(h.x, -h.y, h.z),
            Vec3::new(h.x, h.y, h.z),
            Vec3::new(-h.x, h.y, h.z),
        ];
        let mut out = [Vec3::ZERO; 8];
        for (i, c) in local.iter().enumerate() {
            out[i] = self.center + rot * (*c);
        }
        out
    }

    pub fn rotation_matrix(&self) -> Mat3 {
        Mat3::from_rotation_z(self.rot_z)
            * Mat3::from_rotation_y(self.rot_y)
            * Mat3::from_rotation_x(self.rot_x)
    }
}

/// Computes the world-space floor anchor `(X, Y, Z=0)` for the human figure beside the furniture,
/// along with the visible project bounding box `(bmin, bmax)`.
pub fn compute_human_origin(project: &Project, side: HumanPlacementSide) -> (Vec3, Vec3, Vec3) {
    let mut bmin = Vec3::splat(f32::INFINITY);
    let mut bmax = Vec3::splat(f32::NEG_INFINITY);

    for p in &project.parts {
        if !project.is_part_visible(p) {
            continue;
        }
        let t = project.get_material_thickness(p.material_id);
        let (pmin, pmax) = p.world_aabb(t);
        bmin = bmin.min(pmin);
        bmax = bmax.max(pmax);
    }

    if !bmin.x.is_finite() {
        bmin = Vec3::ZERO;
        bmax = Vec3::new(800.0, 500.0, 720.0);
    }

    let offset_x = 270.0;
    let x = match side {
        HumanPlacementSide::Right => bmax.x + offset_x,
        HumanPlacementSide::Left => bmin.x - offset_x,
    };
    let y = (bmin.y + bmax.y) * 0.5;
    (Vec3::new(x, y, 0.0), bmin, bmax)
}

/// Builds a stylized, anatomically proportioned 3D human mannequin standing on `origin_floor` (`Z = 0`)
/// with one arm relaxed at the side and the arm closest to the cabinet raised straight upward
/// to `1.24 * height_mm` (fingertip reach height without a stool).
pub fn build_human_figure_boxes(
    origin_floor: Vec3,
    height_mm: f32,
    raise_left_arm: bool,
) -> Vec<HumanBox3D> {
    let h = height_mm.clamp(1200.0, 2200.0);

    // Subtle, non-distracting architectural mannequin palette
    let col_skin = [212, 198, 184];
    let col_shirt = [90, 138, 186];
    let col_pants = [68, 92, 122];
    let col_shoes = [52, 58, 68];

    // Helper to place an axis-aligned box by exact Z range [z0..z1] and local (x, y) center
    let make_box = |cx: f32, cy: f32, z0: f32, z1: f32, wx: f32, dy: f32, rgb: [u8; 3]| -> HumanBox3D {
        HumanBox3D {
            center: origin_floor + Vec3::new(cx, cy, (z0 + z1) * 0.5),
            half_size: Vec3::new(wx * 0.5, dy * 0.5, (z1 - z0) * 0.5),
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            color_rgb: rgb,
        }
    };

    let leg_x = 0.058 * h;
    let shoulder_x = 0.145 * h;
    let raised_sign = if raise_left_arm { -1.0 } else { 1.0 };
    let relaxed_sign = -raised_sign;

    let mut boxes = Vec::with_capacity(16);

    // 1. Feet / Shoes (Z: 0.000 .. 0.045 H)
    boxes.push(make_box(-leg_x, 0.025 * h, 0.0, 0.045 * h, 0.056 * h, 0.145 * h, col_shoes));
    boxes.push(make_box(leg_x, 0.025 * h, 0.0, 0.045 * h, 0.056 * h, 0.145 * h, col_shoes));

    // 2. Lower legs / Shins (Z: 0.045 .. 0.285 H)
    boxes.push(make_box(-leg_x, 0.0, 0.045 * h, 0.285 * h, 0.062 * h, 0.068 * h, col_pants));
    boxes.push(make_box(leg_x, 0.0, 0.045 * h, 0.285 * h, 0.062 * h, 0.068 * h, col_pants));

    // 3. Upper legs / Thighs (Z: 0.285 .. 0.515 H)
    boxes.push(make_box(-leg_x, 0.0, 0.285 * h, 0.515 * h, 0.082 * h, 0.092 * h, col_pants));
    boxes.push(make_box(leg_x, 0.0, 0.285 * h, 0.515 * h, 0.082 * h, 0.092 * h, col_pants));

    // 4. Pelvis / Hips (Z: 0.505 .. 0.585 H)
    boxes.push(make_box(0.0, 0.0, 0.505 * h, 0.585 * h, 0.195 * h, 0.112 * h, col_pants));

    // 5. Torso / Chest (Z: 0.585 .. 0.820 H)
    boxes.push(make_box(0.0, 0.0, 0.585 * h, 0.820 * h, 0.228 * h, 0.125 * h, col_shirt));

    // 6. Neck (Z: 0.820 .. 0.865 H)
    boxes.push(make_box(0.0, 0.0, 0.820 * h, 0.865 * h, 0.064 * h, 0.064 * h, col_skin));

    // 7. Head (Z: 0.865 .. 1.000 H -> exact top at height_mm!)
    boxes.push(make_box(0.0, 0.008 * h, 0.865 * h, 1.000 * h, 0.098 * h, 0.115 * h, col_skin));

    // 8. Relaxed arm hanging naturally at side (away from cabinet)
    let rx = relaxed_sign * shoulder_x;
    boxes.push(make_box(rx, 0.0, 0.635 * h, 0.812 * h, 0.056 * h, 0.058 * h, col_shirt)); // upper arm
    boxes.push(make_box(rx, 0.008 * h, 0.495 * h, 0.635 * h, 0.048 * h, 0.050 * h, col_skin)); // forearm
    boxes.push(make_box(rx, 0.012 * h, 0.430 * h, 0.495 * h, 0.038 * h, 0.052 * h, col_skin)); // hand

    // 9. Raised arm reaching straight upward toward cabinet top (Z: 0.805 .. 1.240 H!)
    let ux = raised_sign * (shoulder_x * 0.94);
    boxes.push(make_box(ux, 0.0, 0.805 * h, 0.990 * h, 0.056 * h, 0.058 * h, col_shirt)); // upper arm raised
    boxes.push(make_box(ux, 0.005 * h, 0.990 * h, 1.150 * h, 0.048 * h, 0.050 * h, col_skin)); // forearm raised
    boxes.push(make_box(ux, 0.008 * h, 1.150 * h, 1.240 * h, 0.036 * h, 0.056 * h, col_skin)); // outstretched hand

    boxes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_human_figure_proportions_and_reach_height() {
        let cfg = HumanFigureConfig::default();
        assert_eq!(cfg.height_mm, 1750.0);
        assert_eq!(cfg.reach_height_mm(), 2170.0);

        let boxes = build_human_figure_boxes(Vec3::ZERO, cfg.height_mm, true);
        let min_z = boxes
            .iter()
            .flat_map(|b| b.world_vertices())
            .map(|v| v.z)
            .fold(f32::INFINITY, f32::min);
        let max_z = boxes
            .iter()
            .flat_map(|b| b.world_vertices())
            .map(|v| v.z)
            .fold(f32::NEG_INFINITY, f32::max);

        assert!(min_z.abs() < 0.01, "Feet must rest on floor Z=0, got {}", min_z);
        assert!(
            (max_z - 2170.0).abs() < 1.0,
            "Raised fingertips should reach ~2170 mm for 1750 mm person, got {}",
            max_z
        );
    }

    #[test]
    fn test_human_origin_clears_demo_cabinet_on_both_sides() {
        let proj = Project::new_demo_cabinet();
        let (orig_r, bmin, bmax) = compute_human_origin(&proj, HumanPlacementSide::Right);
        assert!(orig_r.x > bmax.x + 200.0);
        assert_eq!(orig_r.z, 0.0);

        let (orig_l, _, _) = compute_human_origin(&proj, HumanPlacementSide::Left);
        assert!(orig_l.x < bmin.x - 200.0);
        assert_eq!(orig_l.z, 0.0);
    }
}
