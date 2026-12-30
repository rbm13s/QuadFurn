use crate::cutter::CuttingReport;
use crate::i18n::AppLanguage;
use crate::model::{PartOrientation, Project};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Category of furniture hardware / fittings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum HardwareCategory {
    #[default]
    Hinges,
    Slides,
    Fasteners,
    Handles,
    Supports,
    Accessories,
}

impl HardwareCategory {
    pub const ALL: [HardwareCategory; 6] = [
        HardwareCategory::Hinges,
        HardwareCategory::Slides,
        HardwareCategory::Fasteners,
        HardwareCategory::Handles,
        HardwareCategory::Supports,
        HardwareCategory::Accessories,
    ];

    pub fn i18n_key(self) -> &'static str {
        match self {
            HardwareCategory::Hinges => "hw.cat_hinges",
            HardwareCategory::Slides => "hw.cat_slides",
            HardwareCategory::Fasteners => "hw.cat_fasteners",
            HardwareCategory::Handles => "hw.cat_handles",
            HardwareCategory::Supports => "hw.cat_supports",
            HardwareCategory::Accessories => "hw.cat_accessories",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            HardwareCategory::Hinges => "hinges",
            HardwareCategory::Slides => "slides",
            HardwareCategory::Fasteners => "fasteners",
            HardwareCategory::Handles => "handles",
            HardwareCategory::Supports => "supports",
            HardwareCategory::Accessories => "accessories",
        }
    }

    pub fn parse_known(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "hinge" | "hinges" | "петли" | "петля" => Some(HardwareCategory::Hinges),
            "slide" | "slides" | "drawer_slides" | "направляющие" => Some(HardwareCategory::Slides),
            "fastener" | "fasteners" | "screws" | "крепёж" | "крепеж" => {
                Some(HardwareCategory::Fasteners)
            }
            "handle" | "handles" | "ручки" | "ручка" => Some(HardwareCategory::Handles),
            "support" | "supports" | "legs" | "опоры" => Some(HardwareCategory::Supports),
            "accessory" | "accessories" | "прочее" | "інше" => Some(HardwareCategory::Accessories),
            _ => None,
        }
    }

    pub fn from_str_loose(s: &str) -> Self {
        Self::parse_known(s).unwrap_or(HardwareCategory::Accessories)
    }
}

/// An editable entry in the user's persistent global Hardware Catalog (`hardware_catalog.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HardwareCatalogItem {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub category: HardwareCategory,
    /// Optional user-defined category name (when non-empty, overrides `category` display label).
    #[serde(default)]
    pub custom_category: String,
    #[serde(default = "default_unit")]
    pub unit: String,
    #[serde(default)]
    pub unit_price: f64,
    /// Optional manufacturer article / SKU (e.g., "BLUM-71B3550") for deduplicated AI/MCP updates.
    #[serde(default)]
    pub sku: String,
    /// Optional supplier website URL (populated manually or by an AI agent via MCP).
    #[serde(default)]
    pub supplier_url: String,
    /// Optional semantic role for auto-estimation:
    /// `"hinge_overlay"`, `"hinge_inset"`, `"slide_ball"`, `"slide_undermount"`,
    /// `"confirmat"`, `"minifix"`, `"shelf_pin"`, `"leg_100"`, `"handle"`, `"rail"`.
    #[serde(default)]
    pub role: String,
}

impl HardwareCatalogItem {
    pub fn display_category(&self, lang: AppLanguage) -> String {
        if !self.custom_category.trim().is_empty() {
            self.custom_category.clone()
        } else {
            lang.t(self.category.i18n_key()).to_string()
        }
    }
}

fn default_catalog_next_id() -> u64 {
    100
}

/// Global, persistent user Hardware Catalog shared across all projects and editable via UI or MCP.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HardwareCatalog {
    pub items: Vec<HardwareCatalogItem>,
    /// Editable list of user-defined custom hardware categories.
    #[serde(default)]
    pub custom_categories: Vec<String>,
    #[serde(default = "default_catalog_next_id")]
    pub next_id: u64,
}

impl Default for HardwareCatalog {
    fn default() -> Self {
        Self::default_localized(AppLanguage::En)
    }
}

impl HardwareCatalog {
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id.max(
            self.items
                .iter()
                .map(|i| i.id)
                .max()
                .unwrap_or(0)
                .saturating_add(1),
        );
        self.next_id = id + 1;
        id
    }

    /// Creates a starter catalog with 10 common cabinet hardware items localized to `lang`.
    pub fn default_localized(lang: AppLanguage) -> Self {
        let mut cat = Self {
            items: Vec::new(),
            custom_categories: Vec::new(),
            next_id: 1,
        };
        for p in HARDWARE_CATALOG_PRESETS {
            let id = cat.alloc_id();
            cat.items.push(HardwareCatalogItem {
                id,
                name: lang.t(p.name_key).to_string(),
                category: p.category,
                custom_category: String::new(),
                unit: lang.t(p.unit_key).to_string(),
                unit_price: 0.0,
                sku: String::new(),
                supplier_url: String::new(),
                role: p.role.to_string(),
            });
        }
        cat
    }

    /// Ensures a custom category exists in `self.custom_categories` (case-insensitive dedupe).
    pub fn ensure_custom_category(&mut self, name: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        if !self
            .custom_categories
            .iter()
            .any(|c| c.eq_ignore_ascii_case(trimmed))
        {
            self.custom_categories.push(trimmed.to_string());
        }
    }

    /// Cross-platform path to the persistent hardware catalog JSON file (next to `settings.json`).
    pub fn catalog_file_path() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata)
                .join("QuadFurn")
                .join("hardware_catalog.json");
        }
        if let Ok(userprofile) = std::env::var("USERPROFILE") {
            return PathBuf::from(userprofile)
                .join("AppData")
                .join("Roaming")
                .join("QuadFurn")
                .join("hardware_catalog.json");
        }
        #[cfg(target_os = "macos")]
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("QuadFurn")
                .join("hardware_catalog.json");
        }
        if let Ok(xdg_config) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg_config.trim().is_empty() {
                return PathBuf::from(xdg_config)
                    .join("QuadFurn")
                    .join("hardware_catalog.json");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join(".config")
                .join("QuadFurn")
                .join("hardware_catalog.json");
        }
        PathBuf::from("quadfurn_hardware_catalog.json")
    }

    /// Loads the user's saved hardware catalog from disk (or creates starter defaults on first run).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_or_default(lang: AppLanguage) -> Self {
        let path = Self::catalog_file_path();
        if let Ok(txt) = std::fs::read_to_string(&path) {
            if let Ok(mut parsed) = serde_json::from_str::<Self>(&txt) {
                let max_id = parsed.items.iter().map(|i| i.id).max().unwrap_or(0);
                if parsed.next_id <= max_id {
                    parsed.next_id = max_id + 1;
                }
                return parsed;
            }
        }
        let fresh = Self::default_localized(lang);
        let _ = fresh.save();
        fresh
    }

    #[cfg(target_arch = "wasm32")]
    pub fn load_or_default(lang: AppLanguage) -> Self {
        Self::default_localized(lang)
    }

    /// Saves the hardware catalog to disk (`hardware_catalog.json`).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn save(&self) -> Result<(), String> {
        let path = Self::catalog_file_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, json).map_err(|e| e.to_string())
    }

    #[cfg(target_arch = "wasm32")]
    pub fn save(&self) -> Result<(), String> {
        Ok(())
    }

    /// Inserts or updates a catalog item matching by `id`, then non-empty `sku`, then case-insensitive `name`.
    /// Supports both built-in and arbitrary custom category names (automatically registered in `custom_categories`).
    /// Returns `(id, created_new)`.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_item_with_category_str(
        &mut self,
        id: Option<u64>,
        name: String,
        category_str: &str,
        unit: String,
        unit_price: f64,
        sku: String,
        supplier_url: String,
        role: String,
    ) -> (u64, bool) {
        let (cat, custom_cat) = if let Some(known) = HardwareCategory::parse_known(category_str) {
            (known, String::new())
        } else if !category_str.trim().is_empty() {
            let cc = category_str.trim().to_string();
            self.ensure_custom_category(&cc);
            (HardwareCategory::Accessories, cc)
        } else {
            (HardwareCategory::Accessories, String::new())
        };
        let (item_id, created) =
            self.upsert_item(id, name, cat, unit, unit_price, sku, supplier_url, role);
        if let Some(it) = self.items.iter_mut().find(|i| i.id == item_id) {
            it.custom_category = custom_cat;
        }
        (item_id, created)
    }

    /// Inserts or updates a catalog item matching by `id`, then non-empty `sku`, then case-insensitive `name`.
    /// Returns `(id, created_new)`.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_item(
        &mut self,
        id: Option<u64>,
        name: String,
        category: HardwareCategory,
        unit: String,
        unit_price: f64,
        sku: String,
        supplier_url: String,
        role: String,
    ) -> (u64, bool) {
        let existing_idx = id
            .and_then(|target_id| self.items.iter().position(|i| i.id == target_id))
            .or_else(|| {
                let trimmed_sku = sku.trim();
                if trimmed_sku.is_empty() {
                    None
                } else {
                    self.items
                        .iter()
                        .position(|i| i.sku.eq_ignore_ascii_case(trimmed_sku))
                }
            })
            .or_else(|| {
                let trimmed_name = name.trim();
                if trimmed_name.is_empty() {
                    None
                } else {
                    self.items
                        .iter()
                        .position(|i| i.name.eq_ignore_ascii_case(trimmed_name))
                }
            });

        if let Some(idx) = existing_idx {
            let item = &mut self.items[idx];
            if !name.trim().is_empty() {
                item.name = name;
            }
            item.category = category;
            if !unit.trim().is_empty() {
                item.unit = unit;
            }
            item.unit_price = unit_price.max(0.0);
            if !sku.trim().is_empty() {
                item.sku = sku;
            }
            if !supplier_url.trim().is_empty() {
                item.supplier_url = supplier_url;
            }
            if !role.trim().is_empty() {
                item.role = role;
            }
            (item.id, false)
        } else {
            let new_id = self.alloc_id();
            self.items.push(HardwareCatalogItem {
                id: new_id,
                name,
                category,
                custom_category: String::new(),
                unit: if unit.trim().is_empty() {
                    default_unit()
                } else {
                    unit
                },
                unit_price: unit_price.max(0.0),
                sku,
                supplier_url,
                role,
            });
            (new_id, true)
        }
    }

    /// Finds the best matching catalog item for a semantic auto-estimation role or category,
    /// preferring priced / most recently updated items over unpriced starter defaults.
    pub fn find_for_role(&self, role: &str, cat: HardwareCategory) -> Option<&HardwareCatalogItem> {
        let role_match = |i: &&HardwareCatalogItem| {
            !role.is_empty() && i.role.eq_ignore_ascii_case(role)
        };
        self.items
            .iter()
            .rev()
            .find(|i| role_match(i) && i.unit_price > 0.0)
            .or_else(|| self.items.iter().rev().find(|i| role_match(i)))
            .or_else(|| {
                self.items
                    .iter()
                    .rev()
                    .find(|i| i.category == cat && i.unit_price > 0.0)
            })
            .or_else(|| self.items.iter().find(|i| i.category == cat))
    }
}

/// A single hardware line item attached to a furniture project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HardwareItem {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub category: HardwareCategory,
    /// Optional user-defined category name (overrides `category` display label when non-empty).
    #[serde(default)]
    pub custom_category: String,
    pub quantity: u32,
    #[serde(default = "default_unit")]
    pub unit: String,
    #[serde(default)]
    pub unit_price: f64,
    /// True if generated by the auto-estimator (so re-running auto-estimate replaces only auto items).
    #[serde(default)]
    pub auto_generated: bool,
}

fn default_unit() -> String {
    "pcs".to_string()
}

impl HardwareItem {
    pub fn total_price(&self) -> f64 {
        (self.quantity as f64) * self.unit_price.max(0.0)
    }

    pub fn display_category(&self, lang: AppLanguage) -> String {
        if !self.custom_category.trim().is_empty() {
            self.custom_category.clone()
        } else {
            lang.t(self.category.i18n_key()).to_string()
        }
    }
}

/// Additional manufacturing work rates & markup for the extended order cost estimate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct OrderCostSettings {
    /// Edge banding application service price per linear meter.
    #[serde(default)]
    pub edge_banding_work_per_m: f64,
    /// Drilling / CNC boring service price per hole.
    #[serde(default)]
    pub drilling_price_per_hole: f64,
    /// Additional flat costs (assembly, delivery, installation, etc.).
    #[serde(default)]
    pub extra_work_cost: f64,
    /// Order markup / margin percentage (0..500%).
    #[serde(default)]
    pub markup_percent: f64,
}

/// Built-in starter catalog entry template.
#[derive(Clone, Debug)]
pub struct HardwareCatalogPreset {
    pub name_key: &'static str,
    pub category: HardwareCategory,
    pub unit_key: &'static str,
    pub default_qty: u32,
    pub role: &'static str,
}

pub const HARDWARE_CATALOG_PRESETS: &[HardwareCatalogPreset] = &[
    HardwareCatalogPreset {
        name_key: "hw.preset_hinge_overlay",
        category: HardwareCategory::Hinges,
        unit_key: "hw.unit_pcs",
        default_qty: 2,
        role: "hinge_overlay",
    },
    HardwareCatalogPreset {
        name_key: "hw.preset_hinge_inset",
        category: HardwareCategory::Hinges,
        unit_key: "hw.unit_pcs",
        default_qty: 2,
        role: "hinge_inset",
    },
    HardwareCatalogPreset {
        name_key: "hw.preset_slide_ball",
        category: HardwareCategory::Slides,
        unit_key: "hw.unit_pair",
        default_qty: 1,
        role: "slide_ball",
    },
    HardwareCatalogPreset {
        name_key: "hw.preset_slide_undermount",
        category: HardwareCategory::Slides,
        unit_key: "hw.unit_pair",
        default_qty: 1,
        role: "slide_undermount",
    },
    HardwareCatalogPreset {
        name_key: "hw.preset_confirmat",
        category: HardwareCategory::Fasteners,
        unit_key: "hw.unit_pcs",
        default_qty: 16,
        role: "confirmat",
    },
    HardwareCatalogPreset {
        name_key: "hw.preset_minifix",
        category: HardwareCategory::Fasteners,
        unit_key: "hw.unit_set",
        default_qty: 8,
        role: "minifix",
    },
    HardwareCatalogPreset {
        name_key: "hw.preset_shelf_pin",
        category: HardwareCategory::Supports,
        unit_key: "hw.unit_pcs",
        default_qty: 4,
        role: "shelf_pin",
    },
    HardwareCatalogPreset {
        name_key: "hw.preset_leg_100",
        category: HardwareCategory::Supports,
        unit_key: "hw.unit_pcs",
        default_qty: 4,
        role: "leg_100",
    },
    HardwareCatalogPreset {
        name_key: "hw.preset_handle",
        category: HardwareCategory::Handles,
        unit_key: "hw.unit_pcs",
        default_qty: 1,
        role: "handle",
    },
    HardwareCatalogPreset {
        name_key: "hw.preset_rail",
        category: HardwareCategory::Accessories,
        unit_key: "hw.unit_pcs",
        default_qty: 1,
        role: "rail",
    },
];

/// Full itemized order cost breakdown.
#[derive(Clone, Debug, Default)]
pub struct OrderCostBreakdown {
    pub sheets_cost: f64,
    pub edge_material_cost: f64,
    pub cutting_work_cost: f64,
    pub edge_work_cost: f64,
    pub drilling_holes_count: usize,
    pub drilling_work_cost: f64,
    pub shop_works_total: f64,
    pub hardware_cost: f64,
    pub extra_work_cost: f64,
    pub subtotal: f64,
    pub markup_amount: f64,
    pub grand_total: f64,
    pub total_edge_m: f64,
}

/// Computes the complete order cost breakdown (sheets + edge banding + cutting + edge work +
/// drilling + hardware + extra works + markup).
pub fn compute_order_cost(project: &Project, report: &CuttingReport) -> OrderCostBreakdown {
    // 1. Sheet materials cost
    let mut sheets_cost = 0.0_f64;
    for mat in &project.materials {
        let count = report
            .sheets
            .iter()
            .filter(|s| s.material_id == mat.id)
            .count();
        sheets_cost += (count as f64) * mat.price_per_sheet.max(0.0);
    }

    // 2. Edge banding material cost & total meters (matched strictly by EdgeId, not name)
    let mut edge_material_cost = 0.0_f64;
    let mut total_edge_m = 0.0_f64;
    for (edge_id, _edge_label, meters, _) in &report.edge_banding_totals_m {
        let m = (*meters as f64).max(0.0);
        total_edge_m += m;
        if let Some(eb) = project.edge_bandings.iter().find(|e| e.id == *edge_id) {
            edge_material_cost += m * eb.price_per_m.max(0.0);
        }
    }

    // 3. Cutting & edge banding service costs
    let cutting_work_cost = (report.total_cut_length_m as f64).max(0.0)
        * project.cutting_settings.cut_price_per_m.max(0.0);
    let edge_work_cost = total_edge_m * project.cost_settings.edge_banding_work_per_m.max(0.0);

    // 4. Drilling holes count (explicit holes on visible parts, or 2 holes per fastener if none placed yet)
    let explicit_holes: usize = project
        .parts
        .iter()
        .filter(|p| project.is_part_visible(p))
        .map(|p| p.drill_holes.len())
        .sum();
    let drilling_holes_count = if explicit_holes > 0 {
        explicit_holes
    } else {
        project
            .hardware_items
            .iter()
            .filter(|h| h.category == HardwareCategory::Fasteners)
            .map(|h| (h.quantity as usize) * 2)
            .sum()
    };
    let drilling_work_cost =
        (drilling_holes_count as f64) * project.cost_settings.drilling_price_per_hole.max(0.0);
    let shop_works_total = cutting_work_cost + edge_work_cost + drilling_work_cost;

    // 5. Hardware total
    let hardware_cost: f64 = project
        .hardware_items
        .iter()
        .map(|h| h.total_price())
        .sum();

    // 6. Extra works & markup
    let extra_work_cost = project.cost_settings.extra_work_cost.max(0.0);
    let subtotal =
        sheets_cost + edge_material_cost + shop_works_total + hardware_cost + extra_work_cost;
    let markup_pct = project.cost_settings.markup_percent.clamp(0.0, 500.0);
    let markup_amount = subtotal * (markup_pct / 100.0);
    let grand_total = subtotal + markup_amount;

    OrderCostBreakdown {
        sheets_cost,
        edge_material_cost,
        cutting_work_cost,
        edge_work_cost,
        drilling_holes_count,
        drilling_work_cost,
        shop_works_total,
        hardware_cost,
        extra_work_cost,
        subtotal,
        markup_amount,
        grand_total,
        total_edge_m,
    }
}

/// Automatically estimates typical hardware quantities from the current 3D project geometry,
/// pulling real names, units, and unit prices from the user's persistent `HardwareCatalog`.
/// Replaces previously auto-generated items while preserving manually added items.
pub fn auto_estimate_hardware(
    project: &mut Project,
    catalog: &HardwareCatalog,
    lang: AppLanguage,
) -> usize {
    let prev_prices: std::collections::HashMap<String, f64> = project
        .hardware_items
        .iter()
        .filter(|h| h.unit_price > 0.0)
        .map(|h| (h.name.clone(), h.unit_price))
        .collect();

    project.hardware_items.retain(|h| !h.auto_generated);

    let visible_parts: Vec<_> = project
        .parts
        .iter()
        .filter(|p| project.is_part_visible(p))
        .collect();

    if visible_parts.is_empty() {
        return 0;
    }

    let mut hinges_qty: u32 = 0;
    let mut drawers_qty: u32 = 0;
    let mut handles_qty: u32 = 0;
    let mut shelves_qty: u32 = 0;
    let mut structural_panels: u32 = 0;

    let mut min_z = f32::MAX;
    let mut max_z = f32::MIN;
    let mut min_x = f32::MAX;
    let mut max_x = f32::MIN;

    for p in &visible_parts {
        let t = project.get_material_thickness(p.material_id);
        let (a, b) = p.world_aabb(t);
        min_z = min_z.min(a.z);
        max_z = max_z.max(b.z);
        min_x = min_x.min(a.x);
        max_x = max_x.max(b.x);
    }

    for p in &visible_parts {
        let t = project.get_material_thickness(p.material_id);
        let (a, b) = p.world_aabb(t);
        let sz = b - a;
        let name_low = p.name.to_lowercase();

        if p.is_facade {
            handles_qty += 1;
            let is_drawer_front = name_low.contains("drawer")
                || name_low.contains("ящик")
                || name_low.contains("шухляд")
                || (sz.z <= 340.0 && sz.x > sz.z * 1.45);
            if is_drawer_front {
                drawers_qty += 1;
            } else {
                let h = sz.z;
                hinges_qty += if h > 1600.0 {
                    4
                } else if h > 1000.0 {
                    3
                } else {
                    2
                };
            }
        } else if t > 6.5 {
            if p.orientation == PartOrientation::HorizontalXY {
                let near_bottom = (a.z - min_z).abs() < 160.0;
                let near_top = (max_z - b.z).abs() < 35.0;
                if !near_bottom && !near_top {
                    shelves_qty += 1;
                } else {
                    structural_panels += 1;
                }
            } else if p.orientation == PartOrientation::VerticalYZ {
                structural_panels += 1;
            }
        }
    }

    let mut added = 0usize;
    let mut push_item =
        |role: &str, name_key: &str, cat: HardwareCategory, qty: u32, unit_key: &str| {
            if qty == 0 {
                return;
            }
            let (name, unit, cat_price, custom_cat) =
                if let Some(ci) = catalog.find_for_role(role, cat) {
                    (
                        ci.name.clone(),
                        ci.unit.clone(),
                        ci.unit_price,
                        ci.custom_category.clone(),
                    )
                } else {
                    (
                        lang.t(name_key).to_string(),
                        lang.t(unit_key).to_string(),
                        0.0,
                        String::new(),
                    )
                };
            let unit_price = if cat_price > 0.0 {
                cat_price
            } else {
                prev_prices.get(&name).copied().unwrap_or(0.0)
            };
            let id = project.alloc_id();
            project.hardware_items.push(HardwareItem {
                id,
                name,
                category: cat,
                custom_category: custom_cat,
                quantity: qty,
                unit,
                unit_price,
                auto_generated: true,
            });
            added += 1;
        };

    push_item(
        "hinge_overlay",
        "hw.preset_hinge_overlay",
        HardwareCategory::Hinges,
        hinges_qty,
        "hw.unit_pcs",
    );
    push_item(
        "slide_ball",
        "hw.preset_slide_ball",
        HardwareCategory::Slides,
        drawers_qty,
        "hw.unit_pair",
    );
    push_item(
        "handle",
        "hw.preset_handle",
        HardwareCategory::Handles,
        handles_qty,
        "hw.unit_pcs",
    );
    push_item(
        "shelf_pin",
        "hw.preset_shelf_pin",
        HardwareCategory::Supports,
        shelves_qty * 4,
        "hw.unit_pcs",
    );
    push_item(
        "confirmat",
        "hw.preset_confirmat",
        HardwareCategory::Fasteners,
        structural_panels * 4,
        "hw.unit_pcs",
    );

    let total_w = (max_x - min_x).max(0.0);
    if total_w > 100.0 {
        let legs = if total_w > 1200.0 { 6 } else { 4 };
        push_item(
            "leg_100",
            "hw.preset_leg_100",
            HardwareCategory::Supports,
            legs,
            "hw.unit_pcs",
        );
    }

    added
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cutter::compute_cutting_layout;
    use crate::wizards::{
        add_doors_to_opening, add_drawers_to_opening, build_carcass, fill_opening_shelves,
        CarcassParams, DoorStyle,
    };
    use glam::Vec3;

    #[test]
    fn test_hardware_auto_estimate_pulls_catalog_prices_and_cost_breakdown() {
        let mut proj = Project::new_empty("Hardware Test");
        let mat_id = proj.materials[0].id;
        let back_id = proj.materials.iter().find(|m| m.thickness_mm <= 4.0).map(|m| m.id);
        let edge_id = proj.edge_bandings.first().map(|e| e.id);

        proj.materials[0].price_per_sheet = 2500.0;
        if let Some(e) = proj.edge_bandings.first_mut() {
            e.price_per_m = 25.0;
        }
        proj.cutting_settings.cut_price_per_m = 40.0;
        proj.cost_settings = OrderCostSettings {
            edge_banding_work_per_m: 35.0,
            drilling_price_per_hole: 10.0,
            extra_work_cost: 500.0,
            markup_percent: 20.0,
        };

        let (gid, _, inner_min, inner_max) = build_carcass(
            &mut proj,
            &CarcassParams {
                width_mm: 800.0,
                height_mm: 2000.0,
                depth_mm: 550.0,
                origin_mm: Vec3::ZERO,
                plinth_height_mm: 100.0,
                material_id: mat_id,
                back_material_id: back_id,
                front_edge_id: edge_id,
                group_name: "Cabinet".to_string(),
                include_back: true,
            },
        );
        fill_opening_shelves(
            &mut proj,
            Vec3::new(inner_min.x, inner_min.y, 900.0),
            inner_max,
            3,
            mat_id,
            Some(gid),
            edge_id,
            10.0,
            "Shelf",
        );
        add_doors_to_opening(
            &mut proj,
            0.0,
            800.0,
            900.0,
            2000.0,
            550.0,
            2,
            DoorStyle::Overlay,
            3.0,
            mat_id,
            Some(gid),
            edge_id,
            "Door",
        );
        add_drawers_to_opening(
            &mut proj,
            inner_min,
            Vec3::new(inner_max.x, inner_max.y, 880.0),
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

        let mut catalog = HardwareCatalog::default_localized(AppLanguage::En);
        // Simulate AI/user updating catalog prices with real supplier items
        let (hinge_cid, created) = catalog.upsert_item(
            None,
            "Blum CLIP top BLUMOTION 110°".to_string(),
            HardwareCategory::Hinges,
            "pcs".to_string(),
            350.0,
            "71B3550".to_string(),
            "https://example.com/71B3550".to_string(),
            "hinge_overlay".to_string(),
        );
        assert!(created);
        // Re-upserting by same SKU updates existing instead of duplicating
        let (hinge_cid2, created2) = catalog.upsert_item(
            None,
            "Blum CLIP top BLUMOTION 110°".to_string(),
            HardwareCategory::Hinges,
            "pcs".to_string(),
            390.0,
            "71B3550".to_string(),
            "".to_string(),
            "hinge_overlay".to_string(),
        );
        assert!(!created2);
        assert_eq!(hinge_cid, hinge_cid2);

        let added = auto_estimate_hardware(&mut proj, &catalog, AppLanguage::En);
        assert!(added >= 5, "Expected at least 5 auto-estimated hardware groups");

        let hinges = proj
            .hardware_items
            .iter()
            .find(|h| h.category == HardwareCategory::Hinges)
            .expect("Hinges must be estimated");
        assert_eq!(hinges.quantity, 6);
        assert!((hinges.unit_price - 390.0).abs() < 1e-2);

        let slides = proj
            .hardware_items
            .iter()
            .find(|h| h.category == HardwareCategory::Slides)
            .expect("Slides must be estimated");
        assert_eq!(slides.quantity, 3);

        let report = compute_cutting_layout(&proj);
        let cost = compute_order_cost(&proj, &report);
        assert!(cost.sheets_cost > 0.0);
        assert!(cost.hardware_cost >= 6.0 * 390.0);
        assert!(cost.shop_works_total > 0.0);
        assert!((cost.markup_amount - cost.subtotal * 0.20).abs() < 1e-2);
        assert!((cost.grand_total - cost.subtotal * 1.20).abs() < 1e-2);
    }

    #[test]
    fn test_edge_banding_cost_distinguishes_same_name_edges_by_id() {
        let mut proj = Project::new_empty("Edge Price Test");
        assert!(proj.edge_bandings.len() >= 3);
        proj.edge_bandings[0].price_per_m = 100.0; // 2.0 mm
        proj.edge_bandings[1].price_per_m = 40.0; // 0.8 mm
        proj.edge_bandings[2].price_per_m = 10.0; // 0.4 mm
        let thin_edge_id = proj.edge_bandings[2].id;
        let mat_id = proj.materials[0].id;

        let pid = proj.alloc_id();
        proj.parts.push(crate::model::PartBlock {
            id: pid,
            name: "Shelf".to_string(),
            group_id: None,
            material_id: mat_id,
            orientation: PartOrientation::HorizontalXY,
            position_mm: Vec3::ZERO,
            length_mm: 1000.0,
            width_mm: 500.0,
            yaw_deg: 0.0,
            grain_fixed: true,
            grain_along_width: false,
            edges: crate::model::PartEdges {
                l1: Some(thin_edge_id),
                l2: None,
                w1: None,
                w2: None,
            },
            visible: true,
            locked: false,
            is_facade: false,
            drill_holes: Vec::new(),
        });

        let report = compute_cutting_layout(&proj);
        let cost = compute_order_cost(&proj, &report);
        assert!(
            (cost.edge_material_cost - 10.0).abs() < 1e-2,
            "Expected 10.0 for 0.4mm edge, got {}",
            cost.edge_material_cost
        );
    }

    #[test]
    fn test_legacy_project_json_without_hardware_deserializes() {
        let proj = Project::new_empty("Legacy");
        let mut val = serde_json::to_value(&proj).unwrap();
        val.as_object_mut().unwrap().remove("hardware_items");
        val.as_object_mut().unwrap().remove("cost_settings");
        let loaded: Project = serde_json::from_value(val).expect("Legacy JSON must load");
        assert!(loaded.hardware_items.is_empty());
        assert_eq!(loaded.cost_settings.markup_percent, 0.0);
    }
}
