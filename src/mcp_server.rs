//! Embedded local Streamable HTTP MCP (Model Context Protocol) server for QuadFurn CAD.
//!
//! Runs in a lightweight background thread using `std::net::TcpListener` (no async runtime needed)
//! and dispatches tool invocations to the main GUI thread so AI agents can build, audit,
//! and refine furniture projects live inside the open QuadFurn workspace.

use crate::analysis::{analyze_project, compute_section_dimensions_2d};
use crate::cutter::{build_specification_i18n, compute_cutting_layout};
use crate::export::{export_spec_to_csv_file_i18n, export_spec_to_pdf_file};
use crate::i18n::AppLanguage;
use crate::model::{
    generate_next_edge_color, generate_next_material_color, CuttingAlgorithm, EdgeBanding,
    GroupId, Material, MaterialId, PartBlock, PartEdges, PartGroup, PartId,
    PartOrientation, Project,
};
use crate::snapping::OrthoAxis;
use crate::wizards::{
    add_doors_to_opening, add_drawers_to_opening, build_carcass, fill_opening_shelves,
    render_project_preview_png, CarcassParams, DoorStyle,
};
use base64::Engine;
use glam::Vec3;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

const MAX_TEXTURE_BYTES: usize = 60 * 1024 * 1024;

/// System instructions delivered during MCP `initialize` so any LLM understands
/// QuadFurn's coordinate system and part orientation conventions with zero ambiguity.
pub const MCP_INSTRUCTIONS: &str = "\
QuadFurn CAD MCP Server — live 3D panel furniture CAD & sheet cutting optimizer.\n\
\n\
COORDINATE SYSTEM (millimeters, right-handed):\n\
- X: Width (left -> right)\n\
- Y: Depth (back wall at Y=0 -> front doors toward +Y)\n\
- Z: Height (floor at Z=0 -> ceiling upward)\n\
\n\
PART ORIENTATIONS (when yaw_deg = 0, position_mm is the minimum corner [min_x, min_y, min_z]):\n\
- HorizontalXY (Shelf / Bottom / Roof): dX = length_mm, dY = width_mm, dZ = thickness_mm\n\
- VerticalYZ (Side Panel / Divider):    dX = thickness_mm, dY = width_mm, dZ = length_mm\n\
- FrontalXZ (Door / Back / Plinth):     dX = width_mm, dY = thickness_mm, dZ = length_mm\n\
\n\
BEST PRACTICES:\n\
1. Prefer high-level builders (build_carcass, fill_opening_shelves, add_doors_to_opening, add_drawers_to_opening) or add_parts_batch.\n\
2. Always set is_facade: true on doors and drawer fronts.\n\
3. Call validate_project after building or editing to catch 3D collisions, sagging shelves, oversized parts, and missing facade edge banding, then fix issues automatically.\n\
4. Call get_project_preview to visually inspect the 4-view projection PNG if needed.\n\
5. When organizing an existing project, use update_group / delete_group and update_parts_batch to rename and group parts cleanly in one atomic Undo step.";

/// Reply payload for a single MCP `tools/call` invocation.
#[derive(Clone, Debug)]
pub struct McpToolReply {
    pub content: Vec<Value>,
    pub is_error: bool,
}

impl McpToolReply {
    pub fn ok_json(val: Value) -> Self {
        let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
        Self {
            content: vec![json!({ "type": "text", "text": text })],
            is_error: false,
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            content: vec![json!({ "type": "text", "text": msg.into() })],
            is_error: true,
        }
    }

    pub fn ok_image_png(png_bytes: &[u8], caption: Value) -> Self {
        let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
        let text = serde_json::to_string_pretty(&caption).unwrap_or_else(|_| caption.to_string());
        Self {
            content: vec![
                json!({ "type": "text", "text": text }),
                json!({ "type": "image", "data": b64, "mimeType": "image/png" }),
            ],
            is_error: false,
        }
    }
}

/// Dispatched tool call sent from the HTTP thread to the main GUI thread.
pub struct McpToolRequest {
    pub name: String,
    pub arguments: Value,
    pub reply_tx: mpsc::SyncSender<McpToolReply>,
}

/// Host abstraction implemented by `QuadFurnApp` (and by a headless test harness in unit tests).
pub trait McpHost {
    fn list_tabs(&self) -> Vec<Value>;
    fn active_tab_index(&self) -> Option<usize>;
    fn switch_tab(&mut self, index: usize) -> Result<(), String>;
    fn create_project_tab(&mut self, name: &str, template: &str, lang: AppLanguage) -> usize;
    fn open_project_file(&mut self, path: &Path) -> Result<usize, String>;
    fn save_active_project(&mut self, path: Option<&Path>) -> Result<String, String>;
    fn active_project(&self) -> Option<&Project>;
    fn active_project_mut_with_undo(&mut self) -> Option<&mut Project>;
    fn undo_active(&mut self) -> bool;
    fn active_language(&self) -> AppLanguage;
    fn hardware_catalog(&self) -> &crate::hardware::HardwareCatalog;
    fn hardware_catalog_mut(&mut self) -> &mut crate::hardware::HardwareCatalog;
    fn save_hardware_catalog(&self) -> Result<(), String>;
    fn fit_active_viewports(&mut self);
    fn select_parts_in_active(&mut self, part_ids: &[PartId], fit_view: bool);
    fn apply_material_texture_bytes(
        &mut self,
        material_id: MaterialId,
        bytes: Vec<u8>,
        filename: String,
        embed_base64: bool,
    ) -> Result<[u8; 3], String>;
}

/// Running handle for the embedded HTTP MCP server.
pub struct McpServerHandle {
    port: u16,
    stop_flag: Arc<AtomicBool>,
    rx: mpsc::Receiver<McpToolRequest>,
    thread_handle: Option<thread::JoinHandle<()>>,
}

impl McpServerHandle {
    /// Starts the local HTTP MCP server on `127.0.0.1:<port>`.
    pub fn start(port: u16, ctx: egui::Context) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| format!("Failed to bind 127.0.0.1:{}: {}", port, e))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("Failed to configure listener: {}", e))?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let (tx, rx) = mpsc::channel::<McpToolRequest>();

        let thread_handle = thread::Builder::new()
            .name(format!("quadfurn-mcp-{}", port))
            .spawn(move || {
                while !stop_clone.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let tx_c = tx.clone();
                            let ctx_c = ctx.clone();
                            let _ = thread::Builder::new()
                                .name("quadfurn-mcp-conn".to_string())
                                .spawn(move || {
                                    handle_http_connection(stream, &tx_c, &ctx_c);
                                });
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(25));
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn MCP thread: {}", e))?;

        Ok(Self {
            port,
            stop_flag,
            rx,
            thread_handle: Some(thread_handle),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn try_recv(&self) -> Option<McpToolRequest> {
        self.rx.try_recv().ok()
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.thread_handle.take() {
            let _ = h.join();
        }
    }

    /// Generates a ready-to-paste MCP client JSON configuration snippet for this port.
    pub fn client_config_json(port: u16) -> String {
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "quadfurn": {
                    "url": format!("http://127.0.0.1:{}/mcp", port)
                }
            }
        }))
        .unwrap_or_default()
    }
}

impl Drop for McpServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Handles a single HTTP/1.1 request on a TCP connection (Streamable HTTP MCP endpoint `/mcp` + `/health`).
fn handle_http_connection(
    mut stream: TcpStream,
    tx: &mpsc::Sender<McpToolRequest>,
    ctx: &egui::Context,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    // 1. Read request line
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let path = parts[1];

    // 2. Read headers
    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }

    // 3. CORS preflight
    if method == "OPTIONS" {
        let resp = "HTTP/1.1 204 No Content\r\n\
            Access-Control-Allow-Origin: *\r\n\
            Access-Control-Allow-Methods: POST, GET, OPTIONS\r\n\
            Access-Control-Allow-Headers: Content-Type, Accept, Mcp-Session-Id\r\n\
            Content-Length: 0\r\n\
            Connection: close\r\n\r\n";
        let _ = stream.write_all(resp.as_bytes());
        return;
    }

    // 4. Health endpoint
    if method == "GET" && (path == "/health" || path == "/") {
        let body = json!({
            "status": "ok",
            "server": "QuadFurn CAD MCP",
            "version": env!("CARGO_PKG_VERSION"),
            "endpoint": "/mcp"
        })
        .to_string();
        write_http_json(&mut stream, 200, "OK", &body);
        return;
    }

    // 5. MCP JSON-RPC POST endpoint (return 405 on GET /mcp per Streamable HTTP spec)
    if method == "GET" && path.starts_with("/mcp") {
        let resp = "HTTP/1.1 405 Method Not Allowed\r\n\
            Allow: POST, OPTIONS\r\n\
            Access-Control-Allow-Origin: *\r\n\
            Content-Length: 0\r\n\
            Connection: close\r\n\r\n";
        let _ = stream.write_all(resp.as_bytes());
        return;
    }
    if method != "POST" || !path.starts_with("/mcp") {
        write_http_json(
            &mut stream,
            404,
            "Not Found",
            &json!({"error": "Use POST /mcp or GET /health"}).to_string(),
        );
        return;
    }

    if content_length > 20 * 1024 * 1024 {
        write_http_json(
            &mut stream,
            413,
            "Payload Too Large",
            &json!({"error": "Request body exceeds 20 MB"}).to_string(),
        );
        return;
    }

    let mut body_buf = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body_buf).is_err() {
        write_http_json(
            &mut stream,
            400,
            "Bad Request",
            &json!({"error": "Incomplete request body"}).to_string(),
        );
        return;
    }

    let req_val: Value = match serde_json::from_slice(&body_buf) {
        Ok(v) => v,
        Err(e) => {
            let err_rpc = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("Parse error: {}", e) }
            });
            write_http_json(&mut stream, 200, "OK", &err_rpc.to_string());
            return;
        }
    };

    let response_opt = handle_jsonrpc_message(&req_val, |tool_name, tool_args| {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if tx
            .send(McpToolRequest {
                name: tool_name.to_string(),
                arguments: tool_args.clone(),
                reply_tx,
            })
            .is_err()
        {
            return McpToolReply::err("QuadFurn GUI thread is not available");
        }
        ctx.request_repaint();
        reply_rx
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|_| McpToolReply::err("Timed out waiting for QuadFurn GUI response"))
    });

    match response_opt {
        Some(rpc_resp) => write_http_json(&mut stream, 200, "OK", &rpc_resp.to_string()),
        None => {
            let resp = "HTTP/1.1 202 Accepted\r\n\
                Access-Control-Allow-Origin: *\r\n\
                Content-Length: 0\r\n\
                Connection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes());
        }
    }
}

fn write_http_json(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let header = format!(
        "HTTP/1.1 {} {}\r\n\
        Content-Type: application/json; charset=utf-8\r\n\
        Access-Control-Allow-Origin: *\r\n\
        Content-Length: {}\r\n\
        Connection: close\r\n\r\n",
        status,
        reason,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

/// Processes a single MCP JSON-RPC 2.0 request/notification.
/// Returns `None` for notifications (no `id`), or `Some(response_json)`.
pub fn handle_jsonrpc_message(
    msg: &Value,
    mut dispatch_tool: impl FnMut(&str, &Value) -> McpToolReply,
) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");

    // Notifications have no id
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id_val = id.unwrap_or(Value::Null);

    match method {
        "initialize" => {
            let proto = msg
                .pointer("/params/protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2025-03-26");
            Some(json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {
                    "protocolVersion": proto,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "quadfurn-cad",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": MCP_INSTRUCTIONS
                }
            }))
        }
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "result": {}
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "result": {
                "tools": mcp_tools_schema()
            }
        })),
        "tools/call" => {
            let tool_name = msg
                .pointer("/params/name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let tool_args = msg
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            let reply = dispatch_tool(tool_name, &tool_args);
            Some(json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {
                    "content": reply.content,
                    "isError": reply.is_error
                }
            }))
        }
        _ => Some(json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "error": {
                "code": -32601,
                "message": format!("Method not found: {}", method)
            }
        })),
    }
}

/// Returns the complete MCP `tools/list` schema for all 29 QuadFurn CAD tools.
pub fn mcp_tools_schema() -> Vec<Value> {
    vec![
        // Group A: Tabs & Project Files
        json!({
            "name": "list_open_tabs",
            "description": "List all open furniture product tabs in QuadFurn CAD with their index, name, part count, and unsaved status.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "switch_tab",
            "description": "Switch the active QuadFurn product tab by 0-based index.",
            "inputSchema": {
                "type": "object",
                "properties": { "index": { "type": "integer", "minimum": 0 } },
                "required": ["index"]
            }
        }),
        json!({
            "name": "create_project",
            "description": "Create a new product tab (empty or demo_cabinet template) and make it active.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "template": { "type": "string", "enum": ["empty", "demo_cabinet"], "default": "empty" },
                    "lang": { "type": "string", "description": "Optional language code (e.g. 'ru', 'en', 'de')" }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "open_project",
            "description": "Open an existing .qfurn / .json project file from disk in a new tab.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        }),
        json!({
            "name": "save_project",
            "description": "Save the active furniture project to a .qfurn file on disk.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string", "description": "Optional target file path (.qfurn). If omitted, saves to current file path." } }
            }
        }),
        json!({
            "name": "get_project_summary",
            "description": "Return a structured JSON overview of the active project: overall dimensions, materials, edge bandings, groups, and all parts (with IDs, names, orientation, coordinates, sizes, AABB, edges, and is_facade).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_parts": { "type": "boolean", "default": true },
                    "group_id": { "type": "integer", "description": "Optional filter to only return parts in this group" }
                }
            }
        }),
        json!({
            "name": "undo",
            "description": "Undo the last modification in the active project tab.",
            "inputSchema": { "type": "object", "properties": {} }
        }),

        // Group B: Materials, Textures, Edge Bandings, Groups
        json!({
            "name": "add_material",
            "description": "Add a sheet material (chipboard, MDF, HDF, plywood) to the active project. Optionally fetch and apply a catalog texture from texture_url, texture_path, or texture_base64.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "thickness_mm": { "type": "number", "default": 18.0 },
                    "sheet_length_mm": { "type": "number", "default": 2800.0 },
                    "sheet_width_mm": { "type": "number", "default": 2070.0 },
                    "color_rgb": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                    "price_per_sheet": { "type": "number", "default": 0.0 },
                    "default_grain_fixed": { "type": "boolean", "default": true },
                    "texture_url": { "type": "string" },
                    "texture_path": { "type": "string" },
                    "texture_base64": { "type": "string" },
                    "embed_texture": { "type": "boolean", "default": true }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "update_material",
            "description": "Update an existing sheet material's name, thickness, sheet dimensions, color, or price per sheet.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "material_id": { "type": "integer" },
                    "name": { "type": "string" },
                    "thickness_mm": { "type": "number" },
                    "sheet_length_mm": { "type": "number" },
                    "sheet_width_mm": { "type": "number" },
                    "color_rgb": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                    "price_per_sheet": { "type": "number" },
                    "default_grain_fixed": { "type": "boolean" }
                },
                "required": ["material_id"]
            }
        }),
        json!({
            "name": "set_material_texture",
            "description": "Load a decor texture (PNG/JPG/WEBP) from a web URL, local file path, or Base64 string onto an existing material, immediately updating the live 3D viewport and extracting its average RGB color.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "material_id": { "type": "integer" },
                    "texture_url": { "type": "string" },
                    "texture_path": { "type": "string" },
                    "texture_base64": { "type": "string" },
                    "filename": { "type": "string" },
                    "embed_in_project": { "type": "boolean", "default": true }
                },
                "required": ["material_id"]
            }
        }),
        json!({
            "name": "add_edge_banding",
            "description": "Add a PVC/ABS edge banding type to the active project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "thickness_mm": { "type": "number", "default": 2.0 },
                    "color_rgb": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                    "price_per_m": { "type": "number", "default": 0.0 }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "update_edge_banding",
            "description": "Update an existing edge banding's name, thickness, color, or price per linear meter.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "edge_id": { "type": "integer" },
                    "name": { "type": "string" },
                    "thickness_mm": { "type": "number" },
                    "color_rgb": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                    "price_per_m": { "type": "number" }
                },
                "required": ["edge_id"]
            }
        }),
        json!({
            "name": "add_group",
            "description": "Create a new part group (folder) in the Part Inspector.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string" } },
                "required": ["name"]
            }
        }),
        json!({
            "name": "update_group",
            "description": "Rename a part group or change its visible / locked / expanded state.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "group_id": { "type": "integer" },
                    "name": { "type": "string" },
                    "visible": { "type": "boolean" },
                    "locked": { "type": "boolean" },
                    "expanded": { "type": "boolean" }
                },
                "required": ["group_id"]
            }
        }),
        json!({
            "name": "delete_group",
            "description": "Delete a part group and optionally reassign its parts to target_group_id (or ungrouped if omitted).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "group_id": { "type": "integer" },
                    "target_group_id": { "type": "integer" }
                },
                "required": ["group_id"]
            }
        }),

        // Group C: Part Construction & Batch Editing
        json!({
            "name": "add_part",
            "description": "Add a single furniture panel (HorizontalXY, VerticalYZ, or FrontalXZ) to the active project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "orientation": { "type": "string", "enum": ["HorizontalXY", "VerticalYZ", "FrontalXZ"] },
                    "position_mm": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "length_mm": { "type": "number" },
                    "width_mm": { "type": "number" },
                    "material_id": { "type": "integer" },
                    "group_id": { "type": "integer" },
                    "yaw_deg": { "type": "number", "default": 0.0 },
                    "is_facade": { "type": "boolean", "default": false },
                    "grain_fixed": { "type": "boolean", "default": true },
                    "grain_along_width": { "type": "boolean", "default": false },
                    "edges": {
                        "type": "object",
                        "properties": {
                            "l1": { "type": ["integer", "null"] },
                            "l2": { "type": ["integer", "null"] },
                            "w1": { "type": ["integer", "null"] },
                            "w2": { "type": ["integer", "null"] }
                        }
                    }
                },
                "required": ["name", "orientation", "position_mm", "length_mm", "width_mm"]
            }
        }),
        json!({
            "name": "add_parts_batch",
            "description": "Add an array of furniture parts in a single atomic Undo step and immediately return collision count.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "parts": { "type": "array", "items": { "type": "object" } }
                },
                "required": ["parts"]
            }
        }),
        json!({
            "name": "update_part",
            "description": "Update any fields of an existing part (name, group_id, material_id, orientation, position_mm, length_mm, width_mm, yaw_deg, is_facade, grain_fixed, edges).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "part_id": { "type": "integer" },
                    "name": { "type": "string" },
                    "group_id": { "type": ["integer", "null"] },
                    "material_id": { "type": "integer" },
                    "orientation": { "type": "string", "enum": ["HorizontalXY", "VerticalYZ", "FrontalXZ"] },
                    "position_mm": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "delta_mm": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "length_mm": { "type": "number" },
                    "width_mm": { "type": "number" },
                    "yaw_deg": { "type": "number" },
                    "is_facade": { "type": "boolean" },
                    "grain_fixed": { "type": "boolean" },
                    "grain_along_width": { "type": "boolean" },
                    "edges": { "type": "object" }
                },
                "required": ["part_id"]
            }
        }),
        json!({
            "name": "update_parts_batch",
            "description": "Batch-update multiple parts in 1 Undo step: either pass an 'updates' array of per-part objects (great for renaming & re-grouping messy projects), or pass 'part_ids' with shared fields (delta_mm, material_id, group_id, is_facade, edges).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "updates": { "type": "array", "items": { "type": "object" } },
                    "part_ids": { "type": "array", "items": { "type": "integer" } },
                    "delta_mm": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "material_id": { "type": "integer" },
                    "group_id": { "type": ["integer", "null"] },
                    "is_facade": { "type": "boolean" },
                    "edges": { "type": "object" }
                }
            }
        }),
        json!({
            "name": "duplicate_parts",
            "description": "Clone selected parts (preserving materials, edges, grain, and is_facade) shifted by offset_mm [dx, dy, dz].",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "part_ids": { "type": "array", "items": { "type": "integer" } },
                    "offset_mm": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "target_group_id": { "type": "integer" }
                },
                "required": ["part_ids", "offset_mm"]
            }
        }),
        json!({
            "name": "delete_parts",
            "description": "Delete parts by their IDs in a single Undo step.",
            "inputSchema": {
                "type": "object",
                "properties": { "part_ids": { "type": "array", "items": { "type": "integer" } } },
                "required": ["part_ids"]
            }
        }),

        // Group D: High-Level Builders (Wizards)
        json!({
            "name": "build_carcass",
            "description": "Build a collision-free rectangular cabinet carcass (left/right sides, inset bottom & top, optional plinth and thin HDF back panel) and return the clear inner opening [min, max].",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "width_mm": { "type": "number" },
                    "height_mm": { "type": "number" },
                    "depth_mm": { "type": "number" },
                    "origin_mm": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "plinth_height_mm": { "type": "number", "default": 0.0 },
                    "material_id": { "type": "integer" },
                    "back_material_id": { "type": "integer" },
                    "front_edge_id": { "type": "integer" },
                    "group_name": { "type": "string", "default": "Carcass" },
                    "include_back": { "type": "boolean", "default": true }
                },
                "required": ["width_mm", "height_mm", "depth_mm"]
            }
        }),
        json!({
            "name": "fill_opening_shelves",
            "description": "Insert N equally spaced horizontal shelves inside a clear opening [min_x,min_y,min_z]..[max_x,max_y,max_z].",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "opening_min": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "opening_max": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "count": { "type": "integer", "minimum": 1, "maximum": 20 },
                    "material_id": { "type": "integer" },
                    "group_id": { "type": "integer" },
                    "front_edge_id": { "type": "integer" },
                    "front_recess_mm": { "type": "number", "default": 10.0 },
                    "name_prefix": { "type": "string", "default": "Shelf" }
                },
                "required": ["opening_min", "opening_max", "count"]
            }
        }),
        json!({
            "name": "add_doors_to_opening",
            "description": "Add 1 to 4 overlay or inset doors (with 4-side edge banding, gaps, and is_facade=true) across a frontal rectangle.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "min_x": { "type": "number" },
                    "max_x": { "type": "number" },
                    "min_z": { "type": "number" },
                    "max_z": { "type": "number" },
                    "front_y": { "type": "number" },
                    "door_count": { "type": "integer", "default": 2, "minimum": 1, "maximum": 4 },
                    "style": { "type": "string", "enum": ["overlay", "inset"], "default": "overlay" },
                    "gap_mm": { "type": "number", "default": 2.0 },
                    "material_id": { "type": "integer" },
                    "group_id": { "type": "integer" },
                    "edge_id": { "type": "integer" },
                    "name_prefix": { "type": "string", "default": "Door" }
                },
                "required": ["min_x", "max_x", "min_z", "max_z", "front_y"]
            }
        }),
        json!({
            "name": "add_drawers_to_opening",
            "description": "Add N complete drawer assemblies (inner box walls, HDF bottom, and front facade with is_facade=true) inside an opening, honoring side slide clearance (default 12.7 mm/side).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "opening_min": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "opening_max": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "count": { "type": "integer", "minimum": 1, "maximum": 10 },
                    "slide_clearance_mm": { "type": "number", "default": 12.7 },
                    "facade_gap_mm": { "type": "number", "default": 3.0 },
                    "box_material_id": { "type": "integer" },
                    "bottom_material_id": { "type": "integer" },
                    "facade_material_id": { "type": "integer" },
                    "group_id": { "type": "integer" },
                    "box_edge_id": { "type": "integer" },
                    "facade_edge_id": { "type": "integer" },
                    "overlay_facade": { "type": "boolean", "default": true },
                    "carcass_thickness_mm": { "type": "number", "default": 18.0 }
                },
                "required": ["opening_min", "opening_max", "count"]
            }
        }),

        // Group E: Engineering Audit, Cutting, Export, Visual Feedback
        json!({
            "name": "validate_project",
            "description": "Run a full engineering audit: 3D collisions, unsupported shelf sag warnings, parts exceeding sheet dimensions, facades missing edge banding, internal section opening dimensions, and human reach check (2170 mm).",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "compute_cutting_and_cost",
            "description": "Compute parts specification, 2D guillotine sheet cutting layout, sheet counts, material yield %, edge banding meters (+15% waste), saw cut meters, and total cost.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "algorithm": { "type": "string", "enum": ["Strip", "LargeOffcut", "MinRemnants", "MinCuts"] },
                    "kerf_mm": { "type": "number" },
                    "trim_mm": { "type": "number" },
                    "cut_price_per_m": { "type": "number" }
                }
            }
        }),
        json!({
            "name": "export_production_files",
            "description": "Export the active project to a multi-page vector PDF Production Passport and/or Excel CSV specification on disk.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pdf_path": { "type": "string" },
                    "csv_path": { "type": "string" },
                    "lang": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "select_and_focus",
            "description": "Select specific part IDs directly in the live QuadFurn GUI and optionally fit all viewports to the model so the user immediately sees what you are referring to.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "part_ids": { "type": "array", "items": { "type": "integer" } },
                    "fit_view": { "type": "boolean", "default": true }
                }
            }
        }),
        json!({
            "name": "get_project_preview",
            "description": "Render a 2x2 quad-view PNG preview (Top XY, 3D Isometric, Front XZ, Side YZ) with collision highlights so you can visually inspect the furniture.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "width": { "type": "integer", "default": 800 },
                    "height": { "type": "integer", "default": 600 },
                    "hide_facades": { "type": "boolean", "default": false }
                }
            }
        }),
        json!({
            "name": "list_hardware_catalog",
            "description": "List all items in the user's persistent global Hardware Catalog (hardware_catalog.json) with IDs, categories, SKUs, units, unit prices, supplier URLs, and auto-estimation roles.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "upsert_hardware_catalog",
            "description": "Create or update one or many items in the user's persistent global Hardware Catalog (e.g., after scanning a furniture hardware supplier website). Matches existing items by id, sku, or name and saves hardware_catalog.json automatically.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "description": "Batch list of hardware catalog items to upsert.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "integer" },
                                "name": { "type": "string" },
                                "category": { "type": "string", "description": "Built-in category (hinges, slides, fasteners, handles, supports, accessories) OR any custom category name (automatically created)." },
                                "unit": { "type": "string", "default": "pcs" },
                                "unit_price": { "type": "number" },
                                "sku": { "type": "string" },
                                "supplier_url": { "type": "string" },
                                "role": { "type": "string", "description": "Optional auto-estimation role: hinge_overlay, hinge_inset, slide_ball, slide_undermount, confirmat, minifix, shelf_pin, leg_100, handle, rail" }
                            },
                            "required": ["name"]
                        }
                    },
                    "id": { "type": "integer" },
                    "name": { "type": "string" },
                    "category": { "type": "string" },
                    "unit": { "type": "string" },
                    "unit_price": { "type": "number" },
                    "sku": { "type": "string" },
                    "supplier_url": { "type": "string" },
                    "role": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "delete_hardware_catalog_item",
            "description": "Delete an item from the persistent global Hardware Catalog by id or sku.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "sku": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "list_project_hardware",
            "description": "List hardware items attached to the active project plus current order cost settings and computed order cost breakdown.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "upsert_project_hardware",
            "description": "Add or update hardware items in the active project BOM (optionally pulling name/unit/price from the global Hardware Catalog by catalog_id or sku).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "Existing project hardware item ID to update (omit to add)." },
                    "catalog_id": { "type": "integer", "description": "Optional ID from list_hardware_catalog to inherit name/category/unit/unit_price." },
                    "sku": { "type": "string", "description": "Optional SKU from list_hardware_catalog." },
                    "name": { "type": "string" },
                    "category": { "type": "string" },
                    "quantity": { "type": "integer", "default": 1 },
                    "unit": { "type": "string" },
                    "unit_price": { "type": "number" }
                }
            }
        }),
        json!({
            "name": "auto_estimate_project_hardware",
            "description": "Automatically estimate hinges, drawer slides, handles, shelf pins, confirmats, and cabinet legs from the active 3D model using prices from the global Hardware Catalog, and return the full order cost breakdown.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
    ]
}

fn parse_vec3(v: Option<&Value>) -> Option<Vec3> {
    let arr = v?.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    Some(Vec3::new(
        arr[0].as_f64()? as f32,
        arr[1].as_f64()? as f32,
        arr[2].as_f64()? as f32,
    ))
}

fn parse_rgb(v: Option<&Value>) -> Option<[u8; 3]> {
    let arr = v?.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    Some([
        arr[0].as_u64()?.min(255) as u8,
        arr[1].as_u64()?.min(255) as u8,
        arr[2].as_u64()?.min(255) as u8,
    ])
}

fn parse_orientation(s: &str) -> Option<PartOrientation> {
    match s {
        "HorizontalXY" => Some(PartOrientation::HorizontalXY),
        "VerticalYZ" => Some(PartOrientation::VerticalYZ),
        "FrontalXZ" => Some(PartOrientation::FrontalXZ),
        _ => None,
    }
}

fn parse_edges_patch(cur: &mut PartEdges, v: &Value) {
    if let Some(obj) = v.as_object() {
        if let Some(val) = obj.get("l1") {
            cur.l1 = val.as_u64();
        }
        if let Some(val) = obj.get("l2") {
            cur.l2 = val.as_u64();
        }
        if let Some(val) = obj.get("w1") {
            cur.w1 = val.as_u64();
        }
        if let Some(val) = obj.get("w2") {
            cur.w2 = val.as_u64();
        }
    }
}

fn parse_lang_code(code: Option<&str>, fallback: AppLanguage) -> AppLanguage {
    let Some(c) = code else {
        return fallback;
    };
    let lc = c.trim().to_lowercase();
    for lang in AppLanguage::ALL {
        if lang.code().eq_ignore_ascii_case(&lc) {
            return lang;
        }
    }
    fallback
}

/// Downloads or reads texture image bytes from `texture_url`, `texture_path`, or `texture_base64`.
fn fetch_texture_bytes(args: &Value) -> Result<(Vec<u8>, String), String> {
    if let Some(b64) = args.get("texture_base64").and_then(|v| v.as_str()) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| format!("Invalid texture_base64: {}", e))?;
        if bytes.len() > MAX_TEXTURE_BYTES {
            return Err("Texture exceeds 60 MB limit".to_string());
        }
        let fname = args
            .get("filename")
            .and_then(|v| v.as_str())
            .unwrap_or("texture.png")
            .to_string();
        return Ok((bytes, fname));
    }

    if let Some(path_str) = args.get("texture_path").and_then(|v| v.as_str()) {
        let p = Path::new(path_str);
        let bytes = std::fs::read(p)
            .map_err(|e| format!("Failed to read texture file '{}': {}", path_str, e))?;
        if bytes.len() > MAX_TEXTURE_BYTES {
            return Err("Texture file exceeds 60 MB limit".to_string());
        }
        let fname = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("texture.png")
            .to_string();
        return Ok((bytes, fname));
    }

    if let Some(url) = args.get("texture_url").and_then(|v| v.as_str()) {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("texture_url must use http:// or https:// scheme".to_string());
        }
        let resp = ureq::get(url)
            .timeout(Duration::from_secs(15))
            .call()
            .map_err(|e| format!("Failed to download texture URL '{}': {}", url, e))?;
        let mut bytes = Vec::new();
        resp.into_reader()
            .take((MAX_TEXTURE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Failed to read texture response: {}", e))?;
        if bytes.len() > MAX_TEXTURE_BYTES {
            return Err("Downloaded texture exceeds 60 MB limit".to_string());
        }
        let fname = args
            .get("filename")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                url.split('?')
                    .next()
                    .unwrap_or(url)
                    .rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("catalog_texture.jpg")
                    .to_string()
            });
        return Ok((bytes, fname));
    }

    Err("Provide one of texture_url, texture_path, or texture_base64".to_string())
}

/// Computes the average RGB color of an encoded PNG/JPG/WEBP texture so 2D views match the decor.
pub fn compute_average_rgb(bytes: &[u8]) -> Result<[u8; 3], String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("Invalid image format (expected PNG/JPG/WEBP): {}", e))?
        .to_rgb8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Ok([200, 180, 150]);
    }
    let step_x = (w / 32).max(1);
    let step_y = (h / 32).max(1);
    let (mut r_sum, mut g_sum, mut b_sum, mut count) = (0u64, 0u64, 0u64, 0u64);
    for y in (0..h).step_by(step_y as usize) {
        for x in (0..w).step_by(step_x as usize) {
            let p = img.get_pixel(x, y);
            r_sum += p[0] as u64;
            g_sum += p[1] as u64;
            b_sum += p[2] as u64;
            count += 1;
        }
    }
    if count == 0 {
        return Ok([200, 180, 150]);
    }
    Ok([
        (r_sum / count) as u8,
        (g_sum / count) as u8,
        (b_sum / count) as u8,
    ])
}

/// Executes any MCP tool call against the live `McpHost` (called on the GUI thread).
pub fn execute_mcp_tool(host: &mut impl McpHost, name: &str, args: &Value) -> McpToolReply {
    match name {
        "list_open_tabs" => McpToolReply::ok_json(json!({
            "active_index": host.active_tab_index(),
            "tabs": host.list_tabs()
        })),

        "switch_tab" => {
            let Some(idx) = args.get("index").and_then(|v| v.as_u64()).map(|n| n as usize) else {
                return McpToolReply::err("Missing required integer 'index'");
            };
            match host.switch_tab(idx) {
                Ok(()) => McpToolReply::ok_json(json!({ "ok": true, "active_index": idx })),
                Err(e) => McpToolReply::err(e),
            }
        }

        "create_project" => {
            let pname = args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("New Cabinet");
            let template = args
                .get("template")
                .and_then(|v| v.as_str())
                .unwrap_or("empty");
            let lang = parse_lang_code(
                args.get("lang").and_then(|v| v.as_str()),
                host.active_language(),
            );
            let idx = host.create_project_tab(pname, template, lang);
            host.fit_active_viewports();
            let summary = host
                .active_project()
                .map(|p| build_project_summary_json(p, true, None))
                .unwrap_or_else(|| json!({}));
            McpToolReply::ok_json(json!({
                "tab_index": idx,
                "project": summary
            }))
        }

        "open_project" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return McpToolReply::err("Missing required string 'path'");
            };
            match host.open_project_file(Path::new(path_str)) {
                Ok(idx) => {
                    host.fit_active_viewports();
                    let summary = host
                        .active_project()
                        .map(|p| build_project_summary_json(p, true, None))
                        .unwrap_or_else(|| json!({}));
                    McpToolReply::ok_json(json!({ "tab_index": idx, "project": summary }))
                }
                Err(e) => McpToolReply::err(e),
            }
        }

        "save_project" => {
            let path_opt = args.get("path").and_then(|v| v.as_str()).map(Path::new);
            match host.save_active_project(path_opt) {
                Ok(saved_path) => McpToolReply::ok_json(json!({ "saved_path": saved_path })),
                Err(e) => McpToolReply::err(e),
            }
        }

        "get_project_summary" => {
            let Some(proj) = host.active_project() else {
                return McpToolReply::err("No active project tab. Call create_project or open_project first.");
            };
            let include_parts = args
                .get("include_parts")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let group_filter = args.get("group_id").and_then(|v| v.as_u64());
            McpToolReply::ok_json(build_project_summary_json(proj, include_parts, group_filter))
        }

        "undo" => {
            let ok = host.undo_active();
            McpToolReply::ok_json(json!({ "undone": ok }))
        }

        "add_material" => {
            let Some(mname) = args.get("name").and_then(|v| v.as_str()) else {
                return McpToolReply::err("Missing required string 'name'");
            };
            let has_tex = args.get("texture_url").is_some()
                || args.get("texture_path").is_some()
                || args.get("texture_base64").is_some();
            let fetched_tex = if has_tex {
                match fetch_texture_bytes(args) {
                    Ok(t) => Some(t),
                    Err(e) => return McpToolReply::err(e),
                }
            } else {
                None
            };

            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let id = proj.alloc_id();
            let color_rgb = parse_rgb(args.get("color_rgb"))
                .unwrap_or_else(|| generate_next_material_color(&proj.materials, id));
            proj.materials.push(Material {
                id,
                name: mname.to_string(),
                thickness_mm: args
                    .get("thickness_mm")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(18.0) as f32,
                color_rgb,
                texture_path: None,
                texture_relative_path: None,
                texture_base64: None,
                sheet_length_mm: args
                    .get("sheet_length_mm")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(2800.0) as f32,
                sheet_width_mm: args
                    .get("sheet_width_mm")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(2070.0) as f32,
                default_grain_fixed: args
                    .get("default_grain_fixed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                price_per_sheet: args
                    .get("price_per_sheet")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0),
            });

            let mut final_rgb = color_rgb;
            if let Some((bytes, fname)) = fetched_tex {
                let embed = args
                    .get("embed_texture")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                match host.apply_material_texture_bytes(id, bytes, fname, embed) {
                    Ok(avg_rgb) => final_rgb = avg_rgb,
                    Err(e) => return McpToolReply::err(e),
                }
            }
            McpToolReply::ok_json(json!({ "material_id": id, "color_rgb": final_rgb }))
        }

        "update_material" => {
            let Some(mid) = args.get("material_id").and_then(|v| v.as_u64()) else {
                return McpToolReply::err("Missing required integer 'material_id'");
            };
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let Some(mat) = proj.materials.iter_mut().find(|m| m.id == mid) else {
                return McpToolReply::err(format!("Material {} not found", mid));
            };
            if let Some(s) = args.get("name").and_then(|v| v.as_str()) {
                mat.name = s.to_string();
            }
            if let Some(v) = args.get("thickness_mm").and_then(|v| v.as_f64()) {
                mat.thickness_mm = (v as f32).clamp(1.0, 100.0);
            }
            if let Some(v) = args.get("sheet_length_mm").and_then(|v| v.as_f64()) {
                mat.sheet_length_mm = (v as f32).clamp(100.0, 10000.0);
            }
            if let Some(v) = args.get("sheet_width_mm").and_then(|v| v.as_f64()) {
                mat.sheet_width_mm = (v as f32).clamp(100.0, 10000.0);
            }
            if let Some(rgb) = parse_rgb(args.get("color_rgb")) {
                mat.color_rgb = rgb;
            }
            if let Some(v) = args.get("price_per_sheet").and_then(|v| v.as_f64()) {
                mat.price_per_sheet = v.max(0.0);
            }
            if let Some(b) = args.get("default_grain_fixed").and_then(|v| v.as_bool()) {
                mat.default_grain_fixed = b;
            }
            McpToolReply::ok_json(json!({ "updated_material_id": mid }))
        }

        "set_material_texture" => {
            let Some(mid) = args.get("material_id").and_then(|v| v.as_u64()) else {
                return McpToolReply::err("Missing required integer 'material_id'");
            };
            let (bytes, fname) = match fetch_texture_bytes(args) {
                Ok(v) => v,
                Err(e) => return McpToolReply::err(e),
            };
            let embed = args
                .get("embed_in_project")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            match host.apply_material_texture_bytes(mid, bytes, fname.clone(), embed) {
                Ok(avg_rgb) => McpToolReply::ok_json(json!({
                    "material_id": mid,
                    "filename": fname,
                    "average_color_rgb": avg_rgb,
                    "embedded": embed
                })),
                Err(e) => McpToolReply::err(e),
            }
        }

        "add_edge_banding" => {
            let Some(ename) = args.get("name").and_then(|v| v.as_str()) else {
                return McpToolReply::err("Missing required string 'name'");
            };
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let id = proj.alloc_id();
            let color_rgb = parse_rgb(args.get("color_rgb"))
                .unwrap_or_else(|| generate_next_edge_color(&proj.edge_bandings, id));
            proj.edge_bandings.push(EdgeBanding {
                id,
                name: ename.to_string(),
                thickness_mm: args
                    .get("thickness_mm")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(2.0) as f32,
                color_rgb,
                price_per_m: args
                    .get("price_per_m")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0),
            });
            McpToolReply::ok_json(json!({ "edge_id": id, "color_rgb": color_rgb }))
        }

        "update_edge_banding" => {
            let Some(eid) = args.get("edge_id").and_then(|v| v.as_u64()) else {
                return McpToolReply::err("Missing required integer 'edge_id'");
            };
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let Some(edge) = proj.edge_bandings.iter_mut().find(|e| e.id == eid) else {
                return McpToolReply::err(format!("Edge banding {} not found", eid));
            };
            if let Some(s) = args.get("name").and_then(|v| v.as_str()) {
                edge.name = s.to_string();
            }
            if let Some(v) = args.get("thickness_mm").and_then(|v| v.as_f64()) {
                edge.thickness_mm = (v as f32).clamp(0.1, 10.0);
            }
            if let Some(rgb) = parse_rgb(args.get("color_rgb")) {
                edge.color_rgb = rgb;
            }
            if let Some(v) = args.get("price_per_m").and_then(|v| v.as_f64()) {
                edge.price_per_m = v.max(0.0);
            }
            McpToolReply::ok_json(json!({ "updated_edge_id": eid }))
        }

        "add_group" => {
            let Some(gname) = args.get("name").and_then(|v| v.as_str()) else {
                return McpToolReply::err("Missing required string 'name'");
            };
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let gid = proj.alloc_id();
            proj.groups.push(PartGroup {
                id: gid,
                name: gname.to_string(),
                visible: true,
                locked: false,
                expanded: true,
            });
            McpToolReply::ok_json(json!({ "group_id": gid }))
        }

        "update_group" => {
            let Some(gid) = args.get("group_id").and_then(|v| v.as_u64()) else {
                return McpToolReply::err("Missing required integer 'group_id'");
            };
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let Some(grp) = proj.groups.iter_mut().find(|g| g.id == gid) else {
                return McpToolReply::err(format!("Group {} not found", gid));
            };
            if let Some(s) = args.get("name").and_then(|v| v.as_str()) {
                grp.name = s.to_string();
            }
            if let Some(b) = args.get("visible").and_then(|v| v.as_bool()) {
                grp.visible = b;
            }
            if let Some(b) = args.get("locked").and_then(|v| v.as_bool()) {
                grp.locked = b;
            }
            if let Some(b) = args.get("expanded").and_then(|v| v.as_bool()) {
                grp.expanded = b;
            }
            McpToolReply::ok_json(json!({ "updated_group_id": gid }))
        }

        "delete_group" => {
            let Some(gid) = args.get("group_id").and_then(|v| v.as_u64()) else {
                return McpToolReply::err("Missing required integer 'group_id'");
            };
            let target = args.get("target_group_id").and_then(|v| v.as_u64());
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            proj.groups.retain(|g| g.id != gid);
            let mut moved = 0usize;
            for p in &mut proj.parts {
                if p.group_id == Some(gid) {
                    p.group_id = target;
                    moved += 1;
                }
            }
            McpToolReply::ok_json(json!({ "deleted_group_id": gid, "reassigned_parts": moved }))
        }

        "add_part" => {
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            match push_part_from_json(proj, args) {
                Ok((id, aabb_min, aabb_max)) => McpToolReply::ok_json(json!({
                    "part_id": id,
                    "aabb_min": [aabb_min.x, aabb_min.y, aabb_min.z],
                    "aabb_max": [aabb_max.x, aabb_max.y, aabb_max.z]
                })),
                Err(e) => McpToolReply::err(e),
            }
        }

        "add_parts_batch" => {
            let Some(arr) = args.get("parts").and_then(|v| v.as_array()) else {
                return McpToolReply::err("Missing required array 'parts'");
            };
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let mut created = Vec::with_capacity(arr.len());
            for (idx, item) in arr.iter().enumerate() {
                match push_part_from_json(proj, item) {
                    Ok((id, _, _)) => created.push(id),
                    Err(e) => {
                        return McpToolReply::err(format!("Error in parts[{}]: {}", idx, e));
                    }
                }
            }
            let report = analyze_project(proj);
            host.fit_active_viewports();
            McpToolReply::ok_json(json!({
                "created_part_ids": created,
                "collision_count": report.collisions.len(),
                "shelf_warning_count": report.shelf_warnings.len()
            }))
        }

        "update_part" => {
            let Some(pid) = args.get("part_id").and_then(|v| v.as_u64()) else {
                return McpToolReply::err("Missing required integer 'part_id'");
            };
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            match apply_part_patch(proj, pid, args) {
                Ok(()) => McpToolReply::ok_json(json!({ "updated_part_id": pid })),
                Err(e) => McpToolReply::err(e),
            }
        }

        "update_parts_batch" => {
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let mut updated_ids = Vec::new();
            if let Some(updates) = args.get("updates").and_then(|v| v.as_array()) {
                for item in updates {
                    let Some(pid) = item.get("part_id").and_then(|v| v.as_u64()) else {
                        return McpToolReply::err("Each item in 'updates' must have 'part_id'");
                    };
                    if let Err(e) = apply_part_patch(proj, pid, item) {
                        return McpToolReply::err(e);
                    }
                    updated_ids.push(pid);
                }
            } else if let Some(pids) = args.get("part_ids").and_then(|v| v.as_array()) {
                for pid_v in pids {
                    let Some(pid) = pid_v.as_u64() else {
                        continue;
                    };
                    if let Err(e) = apply_part_patch(proj, pid, args) {
                        return McpToolReply::err(e);
                    }
                    updated_ids.push(pid);
                }
            } else {
                return McpToolReply::err("Provide either 'updates' array or 'part_ids' array");
            }
            let report = analyze_project(proj);
            McpToolReply::ok_json(json!({
                "updated_part_ids": updated_ids,
                "collision_count": report.collisions.len(),
                "shelf_warning_count": report.shelf_warnings.len()
            }))
        }

        "duplicate_parts" => {
            let Some(pids) = args.get("part_ids").and_then(|v| v.as_array()) else {
                return McpToolReply::err("Missing required array 'part_ids'");
            };
            let offset = parse_vec3(args.get("offset_mm")).unwrap_or(Vec3::ZERO);
            let target_gid = args.get("target_group_id").and_then(|v| v.as_u64());
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let id_list: Vec<PartId> = pids.iter().filter_map(|v| v.as_u64()).collect();
            let originals: Vec<PartBlock> = proj
                .parts
                .iter()
                .filter(|p| id_list.contains(&p.id))
                .cloned()
                .collect();
            let mut new_ids = Vec::with_capacity(originals.len());
            for mut p in originals {
                let nid = proj.alloc_id();
                p.id = nid;
                p.position_mm += offset;
                if let Some(gid) = target_gid {
                    p.group_id = Some(gid);
                }
                proj.parts.push(p);
                new_ids.push(nid);
            }
            McpToolReply::ok_json(json!({ "created_part_ids": new_ids }))
        }

        "delete_parts" => {
            let Some(pids) = args.get("part_ids").and_then(|v| v.as_array()) else {
                return McpToolReply::err("Missing required array 'part_ids'");
            };
            let id_list: Vec<PartId> = pids.iter().filter_map(|v| v.as_u64()).collect();
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let before = proj.parts.len();
            proj.parts.retain(|p| !id_list.contains(&p.id));
            let removed = before - proj.parts.len();
            McpToolReply::ok_json(json!({ "deleted_count": removed }))
        }

        "build_carcass" => {
            let Some(w) = args.get("width_mm").and_then(|v| v.as_f64()).map(|n| n as f32) else {
                return McpToolReply::err("Missing required number 'width_mm'");
            };
            let Some(h) = args.get("height_mm").and_then(|v| v.as_f64()).map(|n| n as f32) else {
                return McpToolReply::err("Missing required number 'height_mm'");
            };
            let Some(d) = args.get("depth_mm").and_then(|v| v.as_f64()).map(|n| n as f32) else {
                return McpToolReply::err("Missing required number 'depth_mm'");
            };
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let default_mat = proj.materials.first().map(|m| m.id).unwrap_or(1);
            let default_back = proj
                .materials
                .iter()
                .find(|m| m.thickness_mm < 6.0)
                .map(|m| m.id);
            let default_edge = proj.edge_bandings.first().map(|e| e.id);

            let params = CarcassParams {
                width_mm: w,
                height_mm: h,
                depth_mm: d,
                origin_mm: parse_vec3(args.get("origin_mm")).unwrap_or(Vec3::ZERO),
                plinth_height_mm: args
                    .get("plinth_height_mm")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as f32,
                material_id: args
                    .get("material_id")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(default_mat),
                back_material_id: args
                    .get("back_material_id")
                    .and_then(|v| v.as_u64())
                    .or(default_back),
                front_edge_id: args
                    .get("front_edge_id")
                    .and_then(|v| v.as_u64())
                    .or(default_edge),
                group_name: args
                    .get("group_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Carcass")
                    .to_string(),
                include_back: args
                    .get("include_back")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
            };
            let (gid, ids, inner_min, inner_max) = build_carcass(proj, &params);
            host.fit_active_viewports();
            McpToolReply::ok_json(json!({
                "group_id": gid,
                "created_part_ids": ids,
                "inner_opening_min": [inner_min.x, inner_min.y, inner_min.z],
                "inner_opening_max": [inner_max.x, inner_max.y, inner_max.z]
            }))
        }

        "fill_opening_shelves" => {
            let Some(omin) = parse_vec3(args.get("opening_min")) else {
                return McpToolReply::err("Missing required [x,y,z] 'opening_min'");
            };
            let Some(omax) = parse_vec3(args.get("opening_max")) else {
                return McpToolReply::err("Missing required [x,y,z] 'opening_max'");
            };
            let count = args.get("count").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let mat_id = args
                .get("material_id")
                .and_then(|v| v.as_u64())
                .unwrap_or_else(|| proj.materials.first().map(|m| m.id).unwrap_or(1));
            let gid = args
                .get("group_id")
                .and_then(|v| v.as_u64())
                .or_else(|| proj.groups.first().map(|g| g.id));
            let edge_id = args
                .get("front_edge_id")
                .and_then(|v| v.as_u64())
                .or_else(|| proj.edge_bandings.first().map(|e| e.id));
            let recess = args
                .get("front_recess_mm")
                .and_then(|v| v.as_f64())
                .unwrap_or(10.0) as f32;
            let prefix = args
                .get("name_prefix")
                .and_then(|v| v.as_str())
                .unwrap_or("Shelf");

            let ids = fill_opening_shelves(
                proj, omin, omax, count, mat_id, gid, edge_id, recess, prefix,
            );
            McpToolReply::ok_json(json!({ "created_part_ids": ids }))
        }

        "add_doors_to_opening" => {
            let (Some(min_x), Some(max_x), Some(min_z), Some(max_z), Some(front_y)) = (
                args.get("min_x").and_then(|v| v.as_f64()).map(|n| n as f32),
                args.get("max_x").and_then(|v| v.as_f64()).map(|n| n as f32),
                args.get("min_z").and_then(|v| v.as_f64()).map(|n| n as f32),
                args.get("max_z").and_then(|v| v.as_f64()).map(|n| n as f32),
                args.get("front_y").and_then(|v| v.as_f64()).map(|n| n as f32),
            ) else {
                return McpToolReply::err(
                    "Missing required numbers: min_x, max_x, min_z, max_z, front_y",
                );
            };
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let mat_id = args
                .get("material_id")
                .and_then(|v| v.as_u64())
                .unwrap_or_else(|| proj.materials.first().map(|m| m.id).unwrap_or(1));
            let gid = args
                .get("group_id")
                .and_then(|v| v.as_u64())
                .or_else(|| proj.groups.last().map(|g| g.id));
            let edge_id = args
                .get("edge_id")
                .and_then(|v| v.as_u64())
                .or_else(|| proj.edge_bandings.first().map(|e| e.id));
            let door_count = args.get("door_count").and_then(|v| v.as_u64()).unwrap_or(2) as usize;
            let style = match args.get("style").and_then(|v| v.as_str()).unwrap_or("overlay") {
                "inset" => DoorStyle::Inset,
                _ => DoorStyle::Overlay,
            };
            let gap = args.get("gap_mm").and_then(|v| v.as_f64()).unwrap_or(2.0) as f32;
            let prefix = args
                .get("name_prefix")
                .and_then(|v| v.as_str())
                .unwrap_or("Door");

            let ids = add_doors_to_opening(
                proj, min_x, max_x, min_z, max_z, front_y, door_count, style, gap, mat_id, gid,
                edge_id, prefix,
            );
            McpToolReply::ok_json(json!({ "created_part_ids": ids }))
        }

        "add_drawers_to_opening" => {
            let Some(omin) = parse_vec3(args.get("opening_min")) else {
                return McpToolReply::err("Missing required [x,y,z] 'opening_min'");
            };
            let Some(omax) = parse_vec3(args.get("opening_max")) else {
                return McpToolReply::err("Missing required [x,y,z] 'opening_max'");
            };
            let count = args.get("count").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let default_mat = proj.materials.first().map(|m| m.id).unwrap_or(1);
            let default_bot = proj
                .materials
                .iter()
                .find(|m| m.thickness_mm < 6.0)
                .map(|m| m.id)
                .unwrap_or(default_mat);
            let default_edge = proj.edge_bandings.first().map(|e| e.id);

            let ids = add_drawers_to_opening(
                proj,
                omin,
                omax,
                count,
                args.get("slide_clearance_mm")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(12.7) as f32,
                args.get("facade_gap_mm")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(3.0) as f32,
                args.get("box_material_id")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(default_mat),
                args.get("bottom_material_id")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(default_bot),
                args.get("facade_material_id")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(default_mat),
                args.get("group_id")
                    .and_then(|v| v.as_u64())
                    .or_else(|| proj.groups.first().map(|g| g.id)),
                args.get("box_edge_id").and_then(|v| v.as_u64()).or(default_edge),
                args.get("facade_edge_id")
                    .and_then(|v| v.as_u64())
                    .or(default_edge),
                args.get("overlay_facade")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                args.get("carcass_thickness_mm")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(18.0) as f32,
            );
            McpToolReply::ok_json(json!({ "created_part_ids": ids }))
        }

        "validate_project" => {
            let Some(proj) = host.active_project() else {
                return McpToolReply::err("No active project tab.");
            };
            McpToolReply::ok_json(build_validation_json(proj))
        }

        "compute_cutting_and_cost" => {
            let has_mutations = args.get("algorithm").is_some()
                || args.get("kerf_mm").is_some()
                || args.get("trim_mm").is_some()
                || args.get("cut_price_per_m").is_some()
                || args.get("edge_banding_work_per_m").is_some()
                || args.get("drilling_price_per_hole").is_some()
                || args.get("extra_work_cost").is_some()
                || args.get("markup_percent").is_some();
            if has_mutations {
                let Some(proj) = host.active_project_mut_with_undo() else {
                    return McpToolReply::err("No active project tab.");
                };
                if let Some(alg) = args.get("algorithm").and_then(|v| v.as_str()) {
                    proj.cutting_settings.algorithm = match alg {
                        "LargeOffcut" => CuttingAlgorithm::LargeUsableOffcut,
                        "MinRemnants" => CuttingAlgorithm::MinimizeRemnants,
                        "MinCuts" => CuttingAlgorithm::MinimizeToolpath,
                        _ => CuttingAlgorithm::StripCutting,
                    };
                }
                if let Some(k) = args.get("kerf_mm").and_then(|v| v.as_f64()) {
                    proj.cutting_settings.kerf_mm = (k as f32).clamp(0.0, 20.0);
                }
                if let Some(t) = args.get("trim_mm").and_then(|v| v.as_f64()) {
                    let tv = (t as f32).clamp(0.0, 100.0);
                    proj.cutting_settings.trim_left_mm = tv;
                    proj.cutting_settings.trim_right_mm = tv;
                    proj.cutting_settings.trim_top_mm = tv;
                    proj.cutting_settings.trim_bottom_mm = tv;
                }
                if let Some(p) = args.get("cut_price_per_m").and_then(|v| v.as_f64()) {
                    proj.cutting_settings.cut_price_per_m = p.max(0.0);
                }
                if let Some(p) = args.get("edge_banding_work_per_m").and_then(|v| v.as_f64()) {
                    proj.cost_settings.edge_banding_work_per_m = p.max(0.0);
                }
                if let Some(p) = args.get("drilling_price_per_hole").and_then(|v| v.as_f64()) {
                    proj.cost_settings.drilling_price_per_hole = p.max(0.0);
                }
                if let Some(p) = args.get("extra_work_cost").and_then(|v| v.as_f64()) {
                    proj.cost_settings.extra_work_cost = p.max(0.0);
                }
                if let Some(p) = args.get("markup_percent").and_then(|v| v.as_f64()) {
                    proj.cost_settings.markup_percent = p.clamp(0.0, 500.0);
                }
            }
            let lang = host.active_language();
            let Some(proj_ref) = host.active_project() else {
                return McpToolReply::err("No active project tab.");
            };
            let spec = build_specification_i18n(proj_ref, lang);
            let layout = compute_cutting_layout(proj_ref);

            let mut mat_cost = 0.0_f64;
            let mut sheets_by_mat: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            for s in &layout.sheets {
                *sheets_by_mat.entry(s.material_name.clone()).or_insert(0) += 1;
                if let Some(m) = proj_ref.get_material(s.material_id) {
                    mat_cost += m.price_per_sheet;
                }
            }
            let mut edge_cost = 0.0_f64;
            let mut edge_summary = Vec::new();
            for (eid, ename, net_m_f32, _) in &layout.edge_banding_totals_m {
                let net_m = *net_m_f32 as f64;
                let with_waste = net_m * 1.15;
                let price_per_m = proj_ref
                    .edge_bandings
                    .iter()
                    .find(|e| e.id == *eid)
                    .map(|e| e.price_per_m)
                    .unwrap_or(0.0);
                edge_cost += with_waste * price_per_m;
                edge_summary.push(json!({
                    "edge_id": eid,
                    "name": ename,
                    "net_m": (net_m * 100.0).round() / 100.0,
                    "with_15pct_waste_m": (with_waste * 100.0).round() / 100.0
                }));
            }
            let cut_len_m = layout.total_cut_length_m as f64;
            let cut_cost = cut_len_m * proj_ref.cutting_settings.cut_price_per_m;
            let unplaced: Vec<String> = layout
                .unplaced_parts
                .iter()
                .map(|u| u.to_string())
                .collect();

            McpToolReply::ok_json(json!({
                "spec_rows_count": spec.len(),
                "total_sheets": layout.sheets.len(),
                "sheets_by_material": sheets_by_mat,
                "yield_percent": (layout.overall_utilization_percent * 10.0).round() / 10.0,
                "total_cut_length_m": (cut_len_m * 100.0).round() / 100.0,
                "unplaced_parts": unplaced,
                "edge_bandings": edge_summary,
                "cost": {
                    "materials": (mat_cost * 100.0).round() / 100.0,
                    "edge_bandings": (edge_cost * 100.0).round() / 100.0,
                    "cutting": (cut_cost * 100.0).round() / 100.0,
                    "total": ((mat_cost + edge_cost + cut_cost) * 100.0).round() / 100.0
                }
            }))
        }

        "export_production_files" => {
            let Some(proj) = host.active_project() else {
                return McpToolReply::err("No active project tab.");
            };
            let lang = parse_lang_code(
                args.get("lang").and_then(|v| v.as_str()),
                host.active_language(),
            );
            let mut exported = Vec::new();
            if let Some(pdf_p) = args.get("pdf_path").and_then(|v| v.as_str()) {
                if let Err(e) = export_spec_to_pdf_file(proj, Path::new(pdf_p), lang) {
                    return McpToolReply::err(format!("PDF export failed: {}", e));
                }
                exported.push(json!({ "type": "pdf", "path": pdf_p }));
            }
            if let Some(csv_p) = args.get("csv_path").and_then(|v| v.as_str()) {
                if let Err(e) = export_spec_to_csv_file_i18n(proj, Path::new(csv_p), lang) {
                    return McpToolReply::err(format!("CSV export failed: {}", e));
                }
                exported.push(json!({ "type": "csv", "path": csv_p }));
            }
            if exported.is_empty() {
                return McpToolReply::err("Provide at least one of pdf_path or csv_path");
            }
            McpToolReply::ok_json(json!({ "exported": exported }))
        }

        "select_and_focus" => {
            let ids: Vec<PartId> = args
                .get("part_ids")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_u64()).collect())
                .unwrap_or_default();
            let fit = args.get("fit_view").and_then(|v| v.as_bool()).unwrap_or(true);
            host.select_parts_in_active(&ids, fit);
            McpToolReply::ok_json(json!({ "selected_part_ids": ids, "fit_view": fit }))
        }

        "get_project_preview" => {
            let Some(proj) = host.active_project() else {
                return McpToolReply::err("No active project tab.");
            };
            let w = args.get("width").and_then(|v| v.as_u64()).unwrap_or(800) as u32;
            let h = args.get("height").and_then(|v| v.as_u64()).unwrap_or(600) as u32;
            let hide_f = args
                .get("hide_facades")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match render_project_preview_png(proj, w, h, hide_f) {
                Ok(png) => McpToolReply::ok_image_png(
                    &png,
                    json!({
                        "layout": "2x2 quad view: top-left=Top XY, top-right=3D Isometric, bottom-left=Front XZ, bottom-right=Side YZ",
                        "width": w,
                        "height": h,
                        "hide_facades": hide_f
                    }),
                ),
                Err(e) => McpToolReply::err(e),
            }
        }

        "list_hardware_catalog" => {
            let cat = host.hardware_catalog();
            let items: Vec<Value> = cat
                .items
                .iter()
                .map(|i| {
                    let cat_name = if !i.custom_category.trim().is_empty() {
                        i.custom_category.as_str()
                    } else {
                        i.category.as_str()
                    };
                    json!({
                        "id": i.id,
                        "name": i.name,
                        "category": cat_name,
                        "unit": i.unit,
                        "unit_price": i.unit_price,
                        "sku": i.sku,
                        "supplier_url": i.supplier_url,
                        "role": i.role
                    })
                })
                .collect();
            McpToolReply::ok_json(json!({
                "catalog_file": crate::hardware::HardwareCatalog::catalog_file_path().display().to_string(),
                "custom_categories": cat.custom_categories,
                "count": items.len(),
                "items": items
            }))
        }

        "upsert_hardware_catalog" => {
            let batch: Vec<Value> = if let Some(arr) = args.get("items").and_then(|v| v.as_array()) {
                arr.clone()
            } else {
                vec![args.clone()]
            };
            if batch.is_empty() {
                return McpToolReply::err("Provide at least one hardware item");
            }
            let cat = host.hardware_catalog_mut();
            let mut results = Vec::new();
            for entry in &batch {
                let id = entry.get("id").and_then(|v| v.as_u64());
                let name = entry
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if name.trim().is_empty() && id.is_none() {
                    continue;
                }
                let category_str = entry
                    .get("category")
                    .and_then(|v| v.as_str())
                    .unwrap_or("accessories");
                let unit = entry
                    .get("unit")
                    .and_then(|v| v.as_str())
                    .unwrap_or("pcs")
                    .to_string();
                let unit_price = entry
                    .get("unit_price")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let sku = entry
                    .get("sku")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let supplier_url = entry
                    .get("supplier_url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let role = entry
                    .get("role")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let (item_id, created) = cat.upsert_item_with_category_str(
                    id,
                    name,
                    category_str,
                    unit,
                    unit_price,
                    sku,
                    supplier_url,
                    role,
                );
                results.push(json!({ "id": item_id, "created": created }));
            }
            let total_items = cat.items.len();
            let save_err = host.save_hardware_catalog().err();
            McpToolReply::ok_json(json!({
                "upserted": results,
                "total_catalog_items": total_items,
                "saved_to_disk": save_err.is_none(),
                "save_error": save_err
            }))
        }

        "delete_hardware_catalog_item" => {
            let id = args.get("id").and_then(|v| v.as_u64());
            let sku = args.get("sku").and_then(|v| v.as_str()).map(|s| s.trim());
            if id.is_none() && sku.unwrap_or("").is_empty() {
                return McpToolReply::err("Provide 'id' or 'sku'");
            }
            let cat = host.hardware_catalog_mut();
            let before = cat.items.len();
            cat.items.retain(|i| {
                let match_id = id.map(|x| i.id == x).unwrap_or(false);
                let match_sku = sku
                    .filter(|s| !s.is_empty())
                    .map(|s| i.sku.eq_ignore_ascii_case(s))
                    .unwrap_or(false);
                !(match_id || match_sku)
            });
            let deleted = before.saturating_sub(cat.items.len());
            let remaining = cat.items.len();
            if deleted > 0 {
                let _ = host.save_hardware_catalog();
            }
            McpToolReply::ok_json(json!({ "deleted": deleted, "remaining": remaining }))
        }

        "list_project_hardware" => {
            let Some(proj) = host.active_project() else {
                return McpToolReply::err("No active project tab.");
            };
            let report = compute_cutting_layout(proj);
            let cost = crate::hardware::compute_order_cost(proj, &report);
            let items: Vec<Value> = proj
                .hardware_items
                .iter()
                .map(|h| {
                    json!({
                        "id": h.id,
                        "name": h.name,
                        "category": h.category.as_str(),
                        "quantity": h.quantity,
                        "unit": h.unit,
                        "unit_price": h.unit_price,
                        "total_price": h.total_price(),
                        "auto_generated": h.auto_generated
                    })
                })
                .collect();
            McpToolReply::ok_json(json!({
                "hardware_items": items,
                "cost_settings": {
                    "cut_price_per_m": proj.cutting_settings.cut_price_per_m,
                    "edge_banding_work_per_m": proj.cost_settings.edge_banding_work_per_m,
                    "drilling_price_per_hole": proj.cost_settings.drilling_price_per_hole,
                    "extra_work_cost": proj.cost_settings.extra_work_cost,
                    "markup_percent": proj.cost_settings.markup_percent
                },
                "order_cost": {
                    "sheets_cost": cost.sheets_cost,
                    "edge_material_cost": cost.edge_material_cost,
                    "cutting_work_cost": cost.cutting_work_cost,
                    "edge_work_cost": cost.edge_work_cost,
                    "drilling_holes_count": cost.drilling_holes_count,
                    "drilling_work_cost": cost.drilling_work_cost,
                    "shop_works_total": cost.shop_works_total,
                    "hardware_cost": cost.hardware_cost,
                    "extra_work_cost": cost.extra_work_cost,
                    "subtotal": cost.subtotal,
                    "markup_amount": cost.markup_amount,
                    "grand_total": cost.grand_total
                }
            }))
        }

        "upsert_project_hardware" => {
            // Optional lookup from global catalog first (before mutable borrow of project)
            let cat_match = args
                .get("catalog_id")
                .and_then(|v| v.as_u64())
                .and_then(|cid| host.hardware_catalog().items.iter().find(|i| i.id == cid).cloned())
                .or_else(|| {
                    args.get("sku").and_then(|v| v.as_str()).and_then(|sku| {
                        let s = sku.trim();
                        if s.is_empty() {
                            None
                        } else {
                            host.hardware_catalog()
                                .items
                                .iter()
                                .find(|i| i.sku.eq_ignore_ascii_case(s))
                                .cloned()
                        }
                    })
                });

            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let existing_id = args.get("id").and_then(|v| v.as_u64());
            let qty = args.get("quantity").and_then(|v| v.as_u64()).unwrap_or(1) as u32;

            if let Some(eid) = existing_id {
                if let Some(item) = proj.hardware_items.iter_mut().find(|h| h.id == eid) {
                    if let Some(n) = args.get("name").and_then(|v| v.as_str()) {
                        item.name = n.to_string();
                    }
                    if let Some(c) = args.get("category").and_then(|v| v.as_str()) {
                        item.category = crate::hardware::HardwareCategory::from_str_loose(c);
                    }
                    if args.get("quantity").is_some() {
                        item.quantity = qty;
                    }
                    if let Some(u) = args.get("unit").and_then(|v| v.as_str()) {
                        item.unit = u.to_string();
                    }
                    if let Some(p) = args.get("unit_price").and_then(|v| v.as_f64()) {
                        item.unit_price = p.max(0.0);
                    }
                    item.auto_generated = false;
                    return McpToolReply::ok_json(json!({ "id": eid, "updated": true }));
                }
                return McpToolReply::err(format!("Project hardware item {} not found", eid));
            }

            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| cat_match.as_ref().map(|c| c.name.clone()))
                .unwrap_or_default();
            if name.trim().is_empty() {
                return McpToolReply::err("Provide 'name', 'catalog_id', or 'sku'");
            }
            let (category, custom_category) = if let Some(c_str) =
                args.get("category").and_then(|v| v.as_str())
            {
                if let Some(known) = crate::hardware::HardwareCategory::parse_known(c_str) {
                    (known, String::new())
                } else {
                    (
                        crate::hardware::HardwareCategory::Accessories,
                        c_str.trim().to_string(),
                    )
                }
            } else if let Some(ref cm) = cat_match {
                (cm.category, cm.custom_category.clone())
            } else {
                (crate::hardware::HardwareCategory::Accessories, String::new())
            };
            let unit = args
                .get("unit")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| cat_match.as_ref().map(|c| c.unit.clone()))
                .unwrap_or_else(|| "pcs".to_string());
            let unit_price = args
                .get("unit_price")
                .and_then(|v| v.as_f64())
                .or_else(|| cat_match.as_ref().map(|c| c.unit_price))
                .unwrap_or(0.0)
                .max(0.0);

            let new_id = proj.alloc_id();
            proj.hardware_items.push(crate::hardware::HardwareItem {
                id: new_id,
                name,
                category,
                custom_category,
                quantity: qty,
                unit,
                unit_price,
                auto_generated: false,
            });
            McpToolReply::ok_json(json!({ "id": new_id, "created": true }))
        }

        "auto_estimate_project_hardware" => {
            let lang = host.active_language();
            let catalog_clone = host.hardware_catalog().clone();
            let Some(proj) = host.active_project_mut_with_undo() else {
                return McpToolReply::err("No active project tab.");
            };
            let added = crate::hardware::auto_estimate_hardware(proj, &catalog_clone, lang);
            let report = compute_cutting_layout(proj);
            let cost = crate::hardware::compute_order_cost(proj, &report);
            let items: Vec<Value> = proj
                .hardware_items
                .iter()
                .map(|h| {
                    json!({
                        "id": h.id,
                        "name": h.name,
                        "category": h.category.as_str(),
                        "quantity": h.quantity,
                        "unit": h.unit,
                        "unit_price": h.unit_price,
                        "total_price": h.total_price()
                    })
                })
                .collect();
            McpToolReply::ok_json(json!({
                "estimated_positions": added,
                "hardware_items": items,
                "hardware_cost": cost.hardware_cost,
                "shop_works_total": cost.shop_works_total,
                "grand_total": cost.grand_total
            }))
        }

        _ => McpToolReply::err(format!("Unknown tool: {}", name)),
    }
}

fn push_part_from_json(project: &mut Project, args: &Value) -> Result<(PartId, Vec3, Vec3), String> {
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or("Missing 'name'")?;
    let orient_str = args
        .get("orientation")
        .and_then(|v| v.as_str())
        .ok_or("Missing 'orientation'")?;
    let orientation = parse_orientation(orient_str)
        .ok_or_else(|| format!("Invalid orientation '{}'", orient_str))?;
    let position_mm = parse_vec3(args.get("position_mm")).ok_or("Missing [x,y,z] 'position_mm'")?;
    let length_mm = args
        .get("length_mm")
        .and_then(|v| v.as_f64())
        .ok_or("Missing 'length_mm'")? as f32;
    let width_mm = args
        .get("width_mm")
        .and_then(|v| v.as_f64())
        .ok_or("Missing 'width_mm'")? as f32;

    let material_id = args
        .get("material_id")
        .and_then(|v| v.as_u64())
        .unwrap_or_else(|| project.materials.first().map(|m| m.id).unwrap_or(1));
    let group_id = args
        .get("group_id")
        .and_then(|v| v.as_u64())
        .or_else(|| project.groups.first().map(|g| g.id));
    let mut edges = PartEdges::default();
    if let Some(ev) = args.get("edges") {
        parse_edges_patch(&mut edges, ev);
    }

    let id = project.alloc_id();
    let part = PartBlock {
        id,
        name: name.to_string(),
        group_id,
        material_id,
        orientation,
        position_mm,
        length_mm: length_mm.max(10.0),
        width_mm: width_mm.max(10.0),
        yaw_deg: args.get("yaw_deg").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32,
        grain_fixed: args
            .get("grain_fixed")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        grain_along_width: args
            .get("grain_along_width")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        edges,
        visible: true,
        locked: false,
        is_facade: args
            .get("is_facade")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        drill_holes: Vec::new(),
    };
    let thick = project.get_material_thickness(material_id);
    let (amin, amax) = part.world_aabb(thick);
    project.parts.push(part);
    Ok((id, amin, amax))
}

fn apply_part_patch(project: &mut Project, pid: PartId, args: &Value) -> Result<(), String> {
    let Some(part) = project.parts.iter_mut().find(|p| p.id == pid) else {
        return Err(format!("Part {} not found", pid));
    };
    if let Some(s) = args.get("name").and_then(|v| v.as_str()) {
        part.name = s.to_string();
    }
    if let Some(gv) = args.get("group_id") {
        part.group_id = gv.as_u64();
    }
    if let Some(mid) = args.get("material_id").and_then(|v| v.as_u64()) {
        part.material_id = mid;
    }
    if let Some(os) = args.get("orientation").and_then(|v| v.as_str()) {
        if let Some(o) = parse_orientation(os) {
            part.orientation = o;
        }
    }
    if let Some(pos) = parse_vec3(args.get("position_mm")) {
        part.position_mm = pos;
    }
    if let Some(delta) = parse_vec3(args.get("delta_mm")) {
        part.position_mm += delta;
    }
    if let Some(l) = args.get("length_mm").and_then(|v| v.as_f64()) {
        part.length_mm = (l as f32).max(10.0);
    }
    if let Some(w) = args.get("width_mm").and_then(|v| v.as_f64()) {
        part.width_mm = (w as f32).max(10.0);
    }
    if let Some(y) = args.get("yaw_deg").and_then(|v| v.as_f64()) {
        part.yaw_deg = y as f32;
    }
    if let Some(b) = args.get("is_facade").and_then(|v| v.as_bool()) {
        part.is_facade = b;
    }
    if let Some(b) = args.get("grain_fixed").and_then(|v| v.as_bool()) {
        part.grain_fixed = b;
    }
    if let Some(b) = args.get("grain_along_width").and_then(|v| v.as_bool()) {
        part.grain_along_width = b;
    }
    if let Some(ev) = args.get("edges") {
        parse_edges_patch(&mut part.edges, ev);
    }
    Ok(())
}

fn build_project_summary_json(
    proj: &Project,
    include_parts: bool,
    group_filter: Option<GroupId>,
) -> Value {
    let mut bmin = Vec3::splat(f32::INFINITY);
    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
    for p in &proj.parts {
        if proj.is_part_visible(p) {
            let t = proj.get_material_thickness(p.material_id);
            let (pmin, pmax) = p.world_aabb(t);
            bmin = bmin.min(pmin);
            bmax = bmax.max(pmax);
        }
    }
    let bounds = if bmin.x.is_finite() {
        json!({
            "min_mm": [bmin.x, bmin.y, bmin.z],
            "max_mm": [bmax.x, bmax.y, bmax.z],
            "size_mm": [bmax.x - bmin.x, bmax.y - bmin.y, bmax.z - bmin.z]
        })
    } else {
        Value::Null
    };

    let materials: Vec<Value> = proj
        .materials
        .iter()
        .map(|m| {
            json!({
                "id": m.id,
                "name": m.name,
                "thickness_mm": m.thickness_mm,
                "sheet_mm": [m.sheet_length_mm, m.sheet_width_mm],
                "color_rgb": m.color_rgb,
                "price_per_sheet": m.price_per_sheet,
                "has_texture": m.texture_base64.is_some() || m.texture_path.is_some()
            })
        })
        .collect();

    let edge_bandings: Vec<Value> = proj
        .edge_bandings
        .iter()
        .map(|e| {
            json!({
                "id": e.id,
                "name": e.name,
                "thickness_mm": e.thickness_mm,
                "price_per_m": e.price_per_m
            })
        })
        .collect();

    let groups: Vec<Value> = proj
        .groups
        .iter()
        .map(|g| {
            json!({
                "id": g.id,
                "name": g.name,
                "visible": g.visible,
                "locked": g.locked
            })
        })
        .collect();

    let parts_val = if include_parts {
        let list: Vec<Value> = proj
            .parts
            .iter()
            .filter(|p| group_filter.is_none() || p.group_id == group_filter)
            .map(|p| {
                let t = proj.get_material_thickness(p.material_id);
                let (pmin, pmax) = p.world_aabb(t);
                json!({
                    "id": p.id,
                    "name": p.name,
                    "group_id": p.group_id,
                    "material_id": p.material_id,
                    "orientation": format!("{:?}", p.orientation),
                    "position_mm": [p.position_mm.x, p.position_mm.y, p.position_mm.z],
                    "length_mm": p.length_mm,
                    "width_mm": p.width_mm,
                    "thickness_mm": t,
                    "yaw_deg": p.yaw_deg,
                    "is_facade": p.is_facade,
                    "grain_fixed": p.grain_fixed,
                    "edges": { "l1": p.edges.l1, "l2": p.edges.l2, "w1": p.edges.w1, "w2": p.edges.w2 },
                    "aabb_min": [pmin.x, pmin.y, pmin.z],
                    "aabb_max": [pmax.x, pmax.y, pmax.z]
                })
            })
            .collect();
        Value::Array(list)
    } else {
        Value::Null
    };

    json!({
        "name": proj.name,
        "parts_count": proj.parts.len(),
        "bounds": bounds,
        "materials": materials,
        "edge_bandings": edge_bandings,
        "groups": groups,
        "parts": parts_val
    })
}

fn build_validation_json(proj: &Project) -> Value {
    let report = analyze_project(proj);

    let collisions: Vec<Value> = report
        .collisions
        .iter()
        .map(|c| {
            json!({
                "part_a": c.part_a,
                "name_a": c.name_a,
                "part_b": c.part_b,
                "name_b": c.name_b,
                "penetration_mm": (c.penetration_mm * 10.0).round() / 10.0
            })
        })
        .collect();

    let shelf_warnings: Vec<Value> = report
        .shelf_warnings
        .iter()
        .map(|w| {
            json!({
                "part_id": w.part_id,
                "name": w.part_name,
                "max_span_mm": w.max_span_mm.round(),
                "recommended_max_mm": w.recommended_max_mm.round(),
                "thickness_mm": w.thickness_mm
            })
        })
        .collect();

    // Check parts exceeding usable sheet dimensions + facades missing edge banding
    let cs = &proj.cutting_settings;
    let mut oversized_parts = Vec::new();
    let mut unbanded_facades = Vec::new();
    let mut max_z = 0.0_f32;

    for p in &proj.parts {
        if !proj.is_part_visible(p) {
            continue;
        }
        let t = proj.get_material_thickness(p.material_id);
        let (_, pmax) = p.world_aabb(t);
        max_z = max_z.max(pmax.z);

        if let Some(m) = proj.get_material(p.material_id) {
            let usable_l = (m.sheet_length_mm - cs.trim_left_mm - cs.trim_right_mm).max(1.0);
            let usable_w = (m.sheet_width_mm - cs.trim_top_mm - cs.trim_bottom_mm).max(1.0);
            let (cl, cw) = p.cut_dimensions_mm(&proj.edge_bandings);
            let fits_normal = cl <= usable_l + 0.1 && cw <= usable_w + 0.1;
            let fits_rot = !p.grain_fixed && cw <= usable_l + 0.1 && cl <= usable_w + 0.1;
            if !fits_normal && !fits_rot {
                oversized_parts.push(json!({
                    "part_id": p.id,
                    "name": p.name,
                    "cut_mm": [cl, cw],
                    "usable_sheet_mm": [usable_l, usable_w]
                }));
            }
        }

        if p.is_facade
            && (p.edges.l1.is_none()
                || p.edges.l2.is_none()
                || p.edges.w1.is_none()
                || p.edges.w2.is_none())
        {
            unbanded_facades.push(json!({
                "part_id": p.id,
                "name": p.name,
                "edges": { "l1": p.edges.l1, "l2": p.edges.l2, "w1": p.edges.w1, "w2": p.edges.w2 }
            }));
        }
    }

    let openings: Vec<Value> = compute_section_dimensions_2d(proj, OrthoAxis::FrontXZ, true)
        .into_iter()
        .map(|d| {
            json!({
                "axis": if d.is_horizontal { "width_X" } else { "height_Z" },
                "clear_mm": d.distance_mm.round()
            })
        })
        .collect();

    let ok = collisions.is_empty() && shelf_warnings.is_empty() && oversized_parts.is_empty();
    json!({
        "ok": ok,
        "collisions": collisions,
        "shelf_warnings": shelf_warnings,
        "oversized_parts": oversized_parts,
        "unbanded_facades": unbanded_facades,
        "internal_openings_front_xz": openings,
        "max_height_mm": max_z.round(),
        "above_175cm_human_reach_2170mm": max_z > 2170.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestHost {
        tabs: Vec<Project>,
        active: usize,
        undo: Vec<Project>,
        catalog: crate::hardware::HardwareCatalog,
    }

    impl TestHost {
        fn new() -> Self {
            Self {
                tabs: vec![Project::new_empty("Test")],
                active: 0,
                undo: Vec::new(),
                catalog: crate::hardware::HardwareCatalog::default_localized(AppLanguage::En),
            }
        }
    }

    impl McpHost for TestHost {
        fn list_tabs(&self) -> Vec<Value> {
            self.tabs
                .iter()
                .enumerate()
                .map(|(i, p)| json!({"index": i, "name": p.name, "parts": p.parts.len()}))
                .collect()
        }
        fn active_tab_index(&self) -> Option<usize> {
            Some(self.active)
        }
        fn switch_tab(&mut self, index: usize) -> Result<(), String> {
            if index < self.tabs.len() {
                self.active = index;
                Ok(())
            } else {
                Err("Out of bounds".to_string())
            }
        }
        fn create_project_tab(&mut self, name: &str, template: &str, lang: AppLanguage) -> usize {
            let mut p = if template == "demo_cabinet" {
                Project::new_demo_cabinet_i18n(lang)
            } else {
                Project::new_empty_i18n(name, lang)
            };
            p.name = name.to_string();
            self.tabs.push(p);
            self.active = self.tabs.len() - 1;
            self.active
        }
        fn open_project_file(&mut self, path: &Path) -> Result<usize, String> {
            let txt = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            let p: Project = serde_json::from_str(&txt).map_err(|e| e.to_string())?;
            self.tabs.push(p);
            self.active = self.tabs.len() - 1;
            Ok(self.active)
        }
        fn save_active_project(&mut self, path: Option<&Path>) -> Result<String, String> {
            let p = path.ok_or("path required in test")?;
            let txt = serde_json::to_string_pretty(&self.tabs[self.active])
                .map_err(|e| e.to_string())?;
            std::fs::write(p, txt).map_err(|e| e.to_string())?;
            Ok(p.display().to_string())
        }
        fn active_project(&self) -> Option<&Project> {
            self.tabs.get(self.active)
        }
        fn active_project_mut_with_undo(&mut self) -> Option<&mut Project> {
            let cur = self.tabs.get(self.active)?.clone();
            self.undo.push(cur);
            self.tabs.get_mut(self.active)
        }
        fn undo_active(&mut self) -> bool {
            if let Some(prev) = self.undo.pop() {
                self.tabs[self.active] = prev;
                true
            } else {
                false
            }
        }
        fn active_language(&self) -> AppLanguage {
            AppLanguage::En
        }
        fn hardware_catalog(&self) -> &crate::hardware::HardwareCatalog {
            &self.catalog
        }
        fn hardware_catalog_mut(&mut self) -> &mut crate::hardware::HardwareCatalog {
            &mut self.catalog
        }
        fn save_hardware_catalog(&self) -> Result<(), String> {
            Ok(())
        }
        fn fit_active_viewports(&mut self) {}
        fn select_parts_in_active(&mut self, _part_ids: &[PartId], _fit_view: bool) {}
        fn apply_material_texture_bytes(
            &mut self,
            material_id: MaterialId,
            bytes: Vec<u8>,
            _filename: String,
            embed_base64: bool,
        ) -> Result<[u8; 3], String> {
            let avg = compute_average_rgb(&bytes)?;
            let proj = &mut self.tabs[self.active];
            let m = proj
                .materials
                .iter_mut()
                .find(|m| m.id == material_id)
                .ok_or("material not found")?;
            m.color_rgb = avg;
            if embed_base64 {
                m.texture_base64 = Some(base64::engine::general_purpose::STANDARD.encode(&bytes));
            }
            Ok(avg)
        }
    }

    #[test]
    fn test_mcp_jsonrpc_full_cabinet_workflow_and_preview() {
        let mut host = TestHost::new();

        // 1. initialize
        let init_resp = handle_jsonrpc_message(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } }),
            |_, _| unreachable!(),
        )
        .unwrap();
        assert!(init_resp["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("HorizontalXY"));

        // 2. tools/list
        let list_resp = handle_jsonrpc_message(
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            |_, _| unreachable!(),
        )
        .unwrap();
        assert!(list_resp["result"]["tools"].as_array().unwrap().len() >= 28);

        // 3. build_carcass + fill_opening_shelves + add_doors_to_opening + validate_project
        let carcass = execute_mcp_tool(
            &mut host,
            "build_carcass",
            &json!({ "width_mm": 800, "height_mm": 2000, "depth_mm": 550, "plinth_height_mm": 80 }),
        );
        assert!(!carcass.is_error);
        let carcass_val: Value = serde_json::from_str(carcass.content[0]["text"].as_str().unwrap()).unwrap();
        let omin = carcass_val["inner_opening_min"].clone();
        let omax = carcass_val["inner_opening_max"].clone();

        let shelves = execute_mcp_tool(
            &mut host,
            "fill_opening_shelves",
            &json!({ "opening_min": omin, "opening_max": omax, "count": 4 }),
        );
        assert!(!shelves.is_error);

        let doors = execute_mcp_tool(
            &mut host,
            "add_doors_to_opening",
            &json!({ "min_x": 0, "max_x": 800, "min_z": 80, "max_z": 2000, "front_y": 550, "door_count": 2 }),
        );
        assert!(!doors.is_error);

        let val_reply = execute_mcp_tool(&mut host, "validate_project", &json!({}));
        assert!(!val_reply.is_error);
        let val_json: Value = serde_json::from_str(val_reply.content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(val_json["ok"], true, "Expected clean validation: {}", val_json);

        // 4. get_project_preview returns PNG image block
        let prev = execute_mcp_tool(&mut host, "get_project_preview", &json!({ "width": 400, "height": 300 }));
        assert!(!prev.is_error);
        assert_eq!(prev.content.len(), 2);
        assert_eq!(prev.content[1]["type"], "image");
        assert_eq!(prev.content[1]["mimeType"], "image/png");

        // 5. MCP Hardware Catalog bulk upsert + auto_estimate_project_hardware
        let up_cat = execute_mcp_tool(
            &mut host,
            "upsert_hardware_catalog",
            &json!({
                "items": [{
                    "name": "Hettich Sensys 110°",
                    "category": "hinges",
                    "unit": "pcs",
                    "unit_price": 420.0,
                    "sku": "HET-8645i",
                    "role": "hinge_overlay"
                }]
            }),
        );
        assert!(!up_cat.is_error);
        let est = execute_mcp_tool(&mut host, "auto_estimate_project_hardware", &json!({}));
        assert!(!est.is_error);
        let est_val: Value = serde_json::from_str(est.content[0]["text"].as_str().unwrap()).unwrap();
        assert!(est_val["hardware_cost"].as_f64().unwrap() >= 420.0 * 4.0);
    }
}
